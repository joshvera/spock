#!/usr/bin/env python3
"""Known-answer traces over maps, sequences, options and sets (RFD0008 "What a line may say"):
`spock trace` against RFD0008's matching rules, written apart from the engine.

The model keeps `m: Map<0..=2, 0..=2>`, `q: Seq<0..=2>` (at most 2 long), `o: Option<0..=2>`
and `s: Set<0..=2>`, with actions `put(k, v)`, `del(k)`, `push(v)`, `pop()`, `set(v:
Option)` and `add(v)`; each seed hides some of them and maybe adds an invariant. Traces are
walks of the model shown partly: a whole field in any of its spellings (a map's pairs, a set's
items in any order and repeated; an option as `"None"`, `null`, `{"Some": v}` or a bare `v`), one
map key (`"m[k]"`, sometimes a key the map lacks), one sequence position (`"q[i]"`), or
nothing; the action named or not, its arguments given or `null`; and then mutated.

The oracle is the reference semantics (trace_oracle.py's) with RFD0008's matching: `Keys`
needs every listed key, `Items` every listed position, an Option's `null` is None and a bare
payload Some, and an argument of `null` is unknown except in an Option, where it is None.
It compares `spock trace --json` (kind, matched, most, and that the behavior is the model's
and matches the lines), `--depth-first`, and a session's pushes and finish.

usage: rich_oracle.py FROM TO [--jobs N] [--spock BIN] [--out DIR]"""
import argparse, concurrent.futures as cf, json, os, random, subprocess, sys

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))
from common import add_common_args, isolate_cache, out_dir, panicked  # noqa: E402

TIMEOUT = 60
V = (0, 1, 2)
ACTIONS = ["put", "del", "push", "pop", "set", "add"]


def gen_model(seed):
    r = random.Random(seed)
    hidden = r.sample(["del", "push", "pop", "add", "set"], r.choice([0, 0, 1, 1, 2]))
    inv = None
    if r.random() < 0.5:
        inv = r.choice([("qlen_o", r.choice(V)), ("m_s", r.choice(V)), ("s_full", None)])
    init = (((0, 1),), (), None, frozenset())
    return {"hidden": hidden, "inv": inv, "init": init}


SPEC = """struct State { m: Map<0..=2, 0..=2>, q: Seq<0..=2>, o: Option<0..=2>, s: Set<0..=2> }
impl State {
    action init() -> State { State { m: {0 -> 1}, q: [], o: None, s: {} } }
    action put(self, k: 0..=2, v: 0..=2) -> State { Self { ..self, m: self.m.update(k, v) } }
    action del(self, k: 0..=2) -> State { require k in self.m.keys(); Self { ..self, m: self.m.remove(k) } }
    action push(self, v: 0..=2) -> State { require self.q.len() < 2; Self { ..self, q: self.q.push(v) } }
    action pop(self) -> State { require self.q.len() > 0; Self { ..self, q: self.q.tail() } }
    action set(self, v: Option<0..=2>) -> State { Self { ..self, o: v } }
    action add(self, v: 0..=2) -> State { Self { ..self, s: self.s | {v} } }
    action next(self) -> State {
        any {
            any k: 0..=2 { any v: 0..=2 { self.put(k, v) } },
            any k: 0..=2 { self.del(k) },
            any v: 0..=2 { self.push(v) },
            self.pop(),
            any v: Option<0..=2> { self.set(v) },
            any v: 0..=2 { self.add(v) },
        }
    }
INV
}
model r { init = State::init; next = State::next; deadlock = false; SETTINGS }
"""


def render(m):
    inv, settings = "", []
    if m["inv"]:
        kind, x = m["inv"]
        body = {"qlen_o": f"!(self.q.len() == 2 && self.o == Some({x}))",
                "m_s": f"!({x} in self.m.keys() && {x} in self.s)",
                "s_full": "self.s.len() < 3"}[kind]
        inv = f"    fn inv(self) -> Bool {{ {body} }}"
        settings.append("invariants = [State::inv];")
    if m["hidden"]:
        settings.append("hidden = [" + ", ".join(f"State::{h}" for h in m["hidden"]) + "];")
    return SPEC.replace("INV", inv).replace("SETTINGS", " ".join(settings))


# States: (m as sorted pairs, q tuple, o None|int, s frozenset).

def steps(s):
    m, q, o, st = s
    md = dict(m)
    out = []
    for k in V:
        for v in V:
            d = dict(md)
            d[k] = v
            out.append(("put", [k, v], (tuple(sorted(d.items())), q, o, st)))
    for k in V:
        if k in md:
            d = dict(md)
            del d[k]
            out.append(("del", [k], (tuple(sorted(d.items())), q, o, st)))
    if len(q) < 2:
        for v in V:
            out.append(("push", [v], (m, q + (v,), o, st)))
    if q:
        out.append(("pop", [], (m, q[1:], o, st)))
    for v in (None, 0, 1, 2):
        out.append(("set", [v], (m, q, v, st)))
    for v in V:
        out.append(("add", [v], (m, q, o, st | {v})))
    return out


def inv_ok(model, s):
    if not model["inv"]:
        return True
    kind, x = model["inv"]
    m, q, o, st = s
    if kind == "qlen_o":
        return not (len(q) == 2 and o == x)
    if kind == "m_s":
        return not (x in dict(m) and x in st)
    return len(st) < 3


# What a line saw: parsed into checks. A field spelled several ways.

def opt_of(j):
    """An Option from a trace's JSON: null and "None" are None, {"Some": v} and a bare v Some."""
    if j is None or j == "None":
        return None
    if isinstance(j, dict):
        return j["Some"]
    return j


def seen_ok(line, s):
    m, q, o, st = s
    md = dict(m)
    for key, val in line.get("state", {}).items():
        if key == "m":
            if dict((k, v) for k, v in val) != md:
                return False
        elif key.startswith("m["):
            k = int(key[2:-1])
            if k not in md or md[k] != val:
                return False
        elif key == "q":
            if tuple(val) != q:
                return False
        elif key.startswith("q["):
            i = int(key[2:-1])
            if i >= len(q) or q[i] != val:
                return False
        elif key == "o":
            if opt_of(val) != o:
                return False
        elif key == "s":
            if set(val) != st:
                return False
    return True


def args_ok(line, act, args):
    if "action" not in line:
        return True
    if line["action"] != f"State::{act}":
        return False
    given = line.get("args")
    if given is None:
        return True
    if len(given) != len(args):
        return False
    for g, a in zip(given, args):
        if act == "set":
            if opt_of(g) != a:  # null in an Option is None
                return False
        elif g is not None and g != a:
            return False
    return True


class Ref:
    def __init__(self, model):
        self.model = model
        self.hidden = set(model["hidden"])

    def close(self, layer):
        seen, todo, bad = set(layer), list(layer), False
        for s in layer:
            bad |= not inv_ok(self.model, s)
        while todo:
            s = todo.pop()
            for a, args, t in steps(s):
                if a in self.hidden and t not in seen:
                    seen.add(t)
                    todo.append(t)
                    bad |= not inv_ok(self.model, t)
        return seen, bad

    def step(self, closure, line):
        nxt, bad = set(), False
        for s in closure:
            for a, args, t in steps(s):
                if args_ok(line, a, args) and seen_ok(line, t):
                    bad |= not inv_ok(self.model, t)
                    nxt.add(t)
            if "action" not in line and seen_ok(line, s):
                nxt.add(s)
        return nxt, bad

    def run(self, lines):
        layer = {self.model["init"]} if seen_ok(lines[0], self.model["init"]) else set()
        if not layer:
            return {"kind": "diverges", "matched": 0}
        if not inv_ok(self.model, self.model["init"]):
            return {"kind": "invariant", "matched": 0}
        most, matched = 0, 1
        for line in lines[1:]:
            closure, bad = self.close(layer)
            most = max(most, len(layer), len(closure))
            if bad:
                return {"kind": "invariant", "matched": matched}
            nxt, bad = self.step(closure, line)
            if bad:
                return {"kind": "invariant", "matched": matched}
            if not nxt:
                return {"kind": "diverges", "matched": matched}
            layer = nxt
            matched += 1
        closure, bad = self.close(layer)
        most = max(most, len(layer), len(closure))
        if bad:
            return {"kind": "invariant", "matched": matched}
        return {"kind": "matches", "matched": matched, "most": most}


def show_state(r, s, rich):
    m, q, o, st = s
    out = {}
    if r.random() < rich:
        k = r.random()
        if k < 0.5:
            pairs = [list(p) for p in m]
            r.shuffle(pairs)
            out["m"] = pairs
        elif m or r.random() < 0.3:
            key = r.choice([p[0] for p in m]) if m and r.random() < 0.85 else r.choice(V)
            out[f"m[{key}]"] = dict(m).get(key, r.choice(V))
    if r.random() < rich:
        if r.random() < 0.5 or not q:
            out["q"] = list(q)
        else:
            i = r.randrange(len(q) + (1 if r.random() < 0.15 else 0))
            out[f"q[{i}]"] = q[i] if i < len(q) else r.choice(V)
    if r.random() < rich:
        out["o"] = (r.choice(["None", None]) if o is None else r.choice([{"Some": o}, o]))
    if r.random() < rich:
        items = list(st) + ([r.choice(list(st))] if st and r.random() < 0.3 else [])
        r.shuffle(items)
        out["s"] = items
    return out


def show_args(r, act, args):
    out = []
    for a in args:
        if act == "set":
            out.append(r.choice(["None", None]) if a is None else r.choice([{"Some": a}, a]))
        else:
            out.append(a if r.random() < 0.8 else None)
    return out


def gen_trace(r, model):
    s = model["init"]
    rich = r.choice([0.3, 0.6, 0.9])
    named = r.choice([0.0, 0.5, 1.0])
    lines = [{"state": show_state(r, s, rich)}]
    for _ in range(r.randint(1, 7)):
        a, args, t = r.choice(steps(s))
        if a not in model["hidden"]:
            line = {}
            if r.random() < named:
                line["action"] = f"State::{a}"
                line["args"] = show_args(r, a, args)
            line["state"] = show_state(r, t, rich)
            lines.append(line)
        s = t
    k = r.random()
    if k < 0.2 and len(lines) > 1:
        i = r.randrange(1, len(lines))
        lines[i] = dict(lines[i])
        lines[i]["state"] = dict(lines[i]["state"])
        lines[i]["state"][r.choice(["m[1]", "q[0]", "o", "s"])] = r.choice([0, 1, 2, [], [1], {"Some": 1}, None])
    elif k < 0.3 and len(lines) > 2:
        i = r.randrange(1, len(lines) - 1)
        lines[i], lines[i + 1] = lines[i + 1], lines[i]
    return lines


def valid_value(line):
    """Whether every value the line saw has its field's type (a mutation may break that; then
    the read is an error, which is not compared), and no field is given whole and in part."""
    keys = line.get("state", {}).keys()
    for f in ("m", "q"):
        if f in keys and any(k.startswith(f + "[") for k in keys):
            return False
    for key, val in line.get("state", {}).items():
        if key.startswith("m[") or key.startswith("q["):
            if not (isinstance(val, int) and not isinstance(val, bool) and val in V):
                return False
        elif key == "o":
            if not (val is None or val == "None" or (isinstance(val, int) and val in V)
                    or (isinstance(val, dict) and val.get("Some") in V)):
                return False
        elif key in ("s", "q"):
            if not (isinstance(val, list) and all(isinstance(x, int) and x in V for x in val)):
                return False
            if key == "q" and len(val) > 10:
                return False
        elif key == "m":
            if not isinstance(val, list):
                return False
    return True


def state_of(e):
    st = e["state"]
    return (tuple(sorted((k, v) for k, v in st["m"])), tuple(st["q"]), opt_of(st["o"]), frozenset(st["s"]))


def behavior_ok(lines, beh, kind, init):
    if not beh:
        return "empty behavior" if kind == "matches" else None
    if state_of(beh[0]) != init:
        return "first state is not initial"
    for prev, e in zip(beh, beh[1:]):
        s, t = state_of(prev), state_of(e)
        if e["action"] is None:
            if s != t:
                return f"a stutter changes the state at {e}"
            continue
        a = e["action"].split("::")[-1]
        args = [opt_of(x) if a == "set" else x for x in e["args"]]
        if not any(aa == a and list(ar) == args and tt == t for aa, ar, tt in steps(s)):
            return f"no step {e['action']}{e['args']} from {prev['state']} to {e['state']}"
    if kind == "matches":
        logged = [e for e in beh if e.get("line") is not None]
        if len(logged) != len(lines):
            return f"{len(logged)} logged steps for {len(lines)} lines"
        for e, line in zip(logged, lines):
            if not seen_ok(line, state_of(e)):
                return f"line {e['line']}'s state doesn't match"
    return None


def takes(R, pushed, line):
    """Whether a session takes `line` after `pushed`: trace_oracle.py's rule."""
    init = R.model["init"]
    if not pushed:
        return seen_ok(line, init) and inv_ok(R.model, init)
    layer = {init}
    for ln in pushed[1:] + [line]:
        closure, bad = R.close(layer)
        if bad:
            return False
        layer, bad = R.step(closure, ln)
        if bad or not layer:
            return False
    return True


def probe_line(r):
    a = r.choice(ACTIONS)
    args = {"put": [r.choice(V), r.choice(V)], "del": [r.choice(V)], "push": [r.choice(V)], "pop": [],
            "set": [r.choice([None, 0, 1, 2])], "add": [r.choice(V)]}[a]
    line = {"action": f"State::{a}", "args": show_args(r, a, args)}
    if r.random() < 0.5:
        line["state"] = show_state(r, (((0, 1),), (), None, frozenset()), 0.3) if r.random() < 0.3 else {}
    return line


def long_session(spock, spec, R, traces, r, values, bad):
    """One session for every trace, reset between them, with --session-values `values` (a
    reset past it reopens the session), and peeks and batched peeks between pushes."""
    sp = subprocess.Popen([spock, "trace", spec, "--session", "--session-values", str(values)],
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    log = []

    def ask(req):
        log.append(req)
        sp.stdin.write(json.dumps(req) + "\n")
        sp.stdin.flush()
        out = sp.stdout.readline()
        if not out:
            raise RuntimeError("session died: " + sp.stderr.read()[-400:])
        return json.loads(out)
    try:
        for lines, want in traces * 2:
            pushed = []
            for line in lines:
                if pushed and r.random() < 0.6:
                    qs = [probe_line(r) for _ in range(r.randint(1, 4))]
                    if r.random() < 0.5:
                        ans = ask({"peeks": qs}).get("answers")
                        if ans is None:
                            # peeks gives no answers where its step stops; ask each then.
                            ans = [ask({"peek": q}) for q in qs]
                    else:
                        ans = [ask({"peek": q}) for q in qs]
                    for q, a in zip(qs, ans):
                        if (a.get("outcome", {}).get("kind") == "took") != takes(R, pushed, q):
                            bad("SESSION peek", json.dumps(q), "after", len(pushed), "got", json.dumps(a)[:200],
                                "want took" if takes(R, pushed, q) else "want refused")
                a = ask({"push": line})
                ok = a.get("outcome", {}).get("kind") == "took"
                if ok != takes(R, pushed, line):
                    bad("SESSION push", json.dumps(line), "after", len(pushed), "got", json.dumps(a)[:200])
                if not ok:
                    break
                pushed.append(line)
            fin = ask({"finish": True})
            if len(pushed) == len(lines):
                if fin.get("outcome", {}).get("kind") != want["kind"] or fin.get("matched") != want["matched"]:
                    bad("SESSION finish", fin.get("outcome"), fin.get("matched"), "want", want["kind"], want["matched"])
            ask({"reset": True})
    except Exception as e:  # noqa: BLE001
        bad("SESSION", repr(e)[:300], json.dumps(log[-4:])[:600])
    finally:
        try:
            sp.stdin.close()
            sp.wait(timeout=10)
        except Exception:  # noqa: BLE001
            sp.kill()


def run_one(spock, root, seed):
    found = []
    bad = lambda *x: found.append(f"seed {seed}: " + " ".join(str(y) for y in x))
    model = gen_model(seed)
    R = Ref(model)
    d = os.path.join(root, f"seed-{seed}")
    os.makedirs(d, exist_ok=True)
    spec = os.path.join(d, "r.spock")
    open(spec, "w").write(render(model))
    r = random.Random(seed * 31 + 7)
    kinds = {}
    traces = []
    for t in range(6):
        lines = gen_trace(r, model)
        if not all(valid_value(x) for x in lines):
            continue
        want = R.run(lines)
        traces.append((lines, want))
        kinds[want["kind"]] = kinds.get(want["kind"], 0) + 1
        path = os.path.join(d, f"t{t}.jsonl")
        open(path, "w").write("".join(json.dumps(x) + "\n" for x in lines))
        for extra in ([], ["--depth-first"]):
            cmd = [spock, "trace", spec, path, "--json", *extra]
            try:
                p = subprocess.run(cmd, capture_output=True, text=True, timeout=TIMEOUT)
            except subprocess.TimeoutExpired:
                bad("TIMEOUT", " ".join(cmd))
                continue
            if panicked(p.stderr):
                bad("PANIC", " ".join(cmd), p.stderr[-300:])
            try:
                got = json.loads(p.stdout.strip().splitlines()[-1])
            except Exception:
                bad("NOJSON", " ".join(cmd), p.returncode, p.stderr[-300:])
                continue
            kind = got.get("outcome", {}).get("kind")
            what = f"{'DEPTH' if extra else 'BATCH'} {path}"
            if kind != want["kind"] or got.get("matched") != want["matched"]:
                bad(what, "kind", kind, got.get("matched"), "want", want["kind"], want["matched"],
                    json.dumps(got.get("outcome"))[:300])
                continue
            if not extra and want["kind"] == "matches" and got.get("most") != want["most"]:
                bad(what, "most", got.get("most"), "want", want["most"])
            why = behavior_ok(lines, got.get("behavior"), want["kind"], model["init"])
            if why:
                bad(what, "behavior:", why)
        # A session: push each line; finish.
        try:
            sp = subprocess.Popen([spock, "trace", spec, "--session"], stdin=subprocess.PIPE,
                                  stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
            took = 0
            for line in lines:
                sp.stdin.write(json.dumps({"push": line}) + "\n")
                sp.stdin.flush()
                ans = json.loads(sp.stdout.readline())
                if ans.get("outcome", {}).get("kind") != "took":
                    break
                took += 1
            sp.stdin.write(json.dumps({"finish": True}) + "\n")
            sp.stdin.flush()
            fin = json.loads(sp.stdout.readline())
            sp.stdin.close()
            sp.wait(timeout=10)
            if took == len(lines):
                if fin.get("outcome", {}).get("kind") != want["kind"] or fin.get("matched") != want["matched"]:
                    bad("SESSION", path, "finish", fin.get("outcome"), fin.get("matched"), "want", want)
            elif want["kind"] == "matches":
                bad("SESSION", path, "refused line", took + 1, "of a trace that matches")
        except Exception as e:  # noqa: BLE001
            bad("SESSION", path, repr(e)[:300])
    long_session(spock, spec, R, traces, r, r.choice([1, 8, 64, 1 << 20]), bad)
    if not found:
        import shutil
        shutil.rmtree(d, ignore_errors=True)
    return found, kinds


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("start", type=int)
    ap.add_argument("end", type=int)
    ap.add_argument("--jobs", type=int, default=4)
    add_common_args(ap, "rich_oracle")
    a = ap.parse_args()
    isolate_cache()
    root = out_dir("rich_oracle", a.out)
    found, kinds = [], {}
    with cf.ThreadPoolExecutor(a.jobs) as ex:
        for f, k in ex.map(lambda s: run_one(a.spock, root, s), range(a.start, a.end)):
            found += f
            for x, n in k.items():
                kinds[x] = kinds.get(x, 0) + n
            for line in f:
                print(line, flush=True)
    print(json.dumps({"seeds": a.end - a.start, "verdicts": kinds, "findings": len(found)}))
    sys.exit(1 if found else 0)


if __name__ == "__main__":
    main()
