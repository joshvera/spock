#!/usr/bin/env python3
"""Hostile traces: each counterexample spock check prints, turned into the JSON lines spock trace
reads and then mutated (a value of another kind, numbers past i64, floats, deep arrays, long
strings, unknown, missing and renamed fields, paths such as `m[k]`, `q[18446744073709551616]`
and `f.g`, an unknown action, arguments of the wrong number and kind, a line that isn't an
object, invalid JSON, a BOM, NULs, CRLF, invalid UTF-8, a line repeated). spock trace must
answer each with a report or a read error: exit 0, 12, 13, 14, 16 or 150 (a match, an invariant
or a property failing on it, none, a coverage gate, a read error), or 20 for an error whose cause
is budget (a run past --max-states) and for nothing else, no panic, no "the engine failed",
no signal, within the time and memory given. With --wasm PKG (wasm-bindgen's nodejs bindings)
each also goes through the module's trace(): it may throw a SpockError, never a RangeError or a
RuntimeError (a trap).

usage: trace_mutate.py SPEC_OR_DIR.. [--seeds 0:2000] [--spock BIN] [--wasm PKG] [--jobs 4]
                       [--timeout 30] [--max-rss-mb 2000] [--out DIR]"""
import argparse, concurrent.futures as cf, json, os, random, subprocess, sys, tempfile
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))
from common import add_common_args, isolate_cache, out_dir, panicked, run, run_json
from differential import models_of, specs_in

KINDS = [True, False, 0, -1, 1, 2**63 - 1, -2**63, 2**63, 2**64, -2**64 - 1, 10**30, 1.5, -0.0, 1e308,
         "x", "", "Read", "None", "Some", [], [1], [[1, 2]], [[1, 2], [1, 3]], {}, {"k": 1}, {"Some": 1},
         {"None": None}, None, [True], ["a", "b"], {"0": 1}]
PATHS = ["{f}[0]", "{f}[18446744073709551616]", "{f}[-1]", "{f}[99999]", "{f}.x", "{f}.0", "{f}[\"k\"]",
         "{f}[[1,2]]", "{f}[0][1]", "{f}[", "{f}]", "{f}[]", "{f}..x", "[0]", ".{f}", "{f}[true]",
         "{f}[null]", "{f}[{{}}]", "{f}[1.5]", "{f}[\"\\u0000\"]", "{f}[0]x", "{f} [0]", "{f}[ 0 ]"]


def deep(n, leaf=1):
    v = leaf
    for _ in range(n):
        v = [v]
    return v


def mutate_value(r, v):
    k = r.random()
    if k < 0.45:
        return r.choice(KINDS)
    if k < 0.55:
        return deep(r.choice([100, 127, 128, 129, 200, 5000]))
    if k < 0.62:
        return "s" * r.choice([1000, 100000, 1 << 20])
    if isinstance(v, list) and v:
        if k < 0.75:
            w = list(v)
            i = r.randrange(len(w))
            w[i] = mutate_value(r, w[i])
            return w
        if k < 0.85:
            return v + v  # duplicates
        return list(reversed(v))
    if isinstance(v, dict) and v:
        w = dict(v)
        key = r.choice(list(w))
        w[key] = mutate_value(r, w[key])
        return w
    if isinstance(v, int) and not isinstance(v, bool):
        return r.choice([v + 1, -v, v * 2**40, 2**63 - 1 - v, v + 0.5])
    return r.choice(KINDS)


def mutate_line(r, d):
    """One mutation of one line's dict, or a raw string for a line that isn't one."""
    d = json.loads(json.dumps(d))
    st = d.get("state")
    op = r.random()
    if op < 0.35 and isinstance(st, dict) and st:
        f = r.choice(list(st))
        st[f] = mutate_value(r, st[f])
    elif op < 0.45 and isinstance(st, dict) and st:
        f = r.choice(list(st))
        p = r.choice(PATHS).format(f=f)
        st[p] = mutate_value(r, st.pop(f)) if r.random() < 0.5 else st.pop(f)
    elif op < 0.5 and isinstance(st, dict):
        st[r.choice(["zz", "", " ", "état", "a" * 1000, "__proto__", "constructor"])] = r.choice(KINDS)
    elif op < 0.55 and isinstance(st, dict) and st:
        st.pop(r.choice(list(st)))
    elif op < 0.6:
        d["state"] = r.choice([[], 1, "s", None, True, deep(50), {"": {}}])
    elif op < 0.68:
        d["action"] = r.choice(["nope", "", "State::next", "State::init", 1, None, [], {"a": 1}, "next", "init", "a" * 10000])
    elif op < 0.76:
        args = d.get("args") or []
        choice = r.random()
        if choice < 0.3:
            d["args"] = args + [r.choice(KINDS)]
        elif choice < 0.5:
            d["args"] = args[:-1]
        elif choice < 0.8 and args:
            i = r.randrange(len(args))
            args[i] = mutate_value(r, args[i])
            d["args"] = args
        else:
            d["args"] = r.choice([None, 1, "x", {}, deep(129)])
    elif op < 0.8:
        d[r.choice(["extra", "line", "", "State", "ACTION"])] = r.choice(KINDS)
    else:
        raw = json.dumps(d)
        return r.choice([
            raw[: max(1, len(raw) // 2)],                  # truncated
            "\ufeff" + raw,                                # BOM
            raw.replace("{", "{\"state\": 1, ", 1),        # a key twice
            raw + "\r",                                    # CRLF
            raw + " " + raw,                               # two objects on a line
            raw.replace(":", ": \u0000", 1),               # NUL
            "[" * 200 + "]" * 200,                         # deep, not an object
            "",                                            # empty line
            "   ",
            "null", "1", "\"s\"", "[]",
            "{\"state\": {}}" * 3,
            "\x80\xff",                                    # becomes invalid UTF-8 below
        ])
    return d


def mutate(r, lines):
    out = list(lines)
    for _ in range(r.choice([1, 1, 1, 2, 3])):
        i = r.randrange(len(out))
        if r.random() < 0.08:
            out[i:i + 1] = [out[i]] * r.choice([2, 50, 2000])
            continue
        out[i] = mutate_line(r, out[i] if isinstance(out[i], dict) else {"state": {}})
    if r.random() < 0.05:
        out = out[: r.randrange(1, len(out) + 1)]
    return out


def wrong_exit(code, report):
    """Whether `code` isn't an exit spock trace may give with `report`, its parsed --json."""
    outcome = report.get("outcome") if isinstance(report, dict) else None
    budget = isinstance(outcome, dict) and (outcome.get("kind"), outcome.get("cause")) == ("error", "budget")
    return code not in (0, 12, 13, 14, 16, 20, 150) or (code == 20) != budget


def encode(lines):
    parts = []
    for l in lines:
        if isinstance(l, dict):
            parts.append(json.dumps(l).encode())
        elif l == "\x80\xff":
            parts.append(b"\x80\xff")
        else:
            parts.append(l.encode("utf-8", "surrogatepass"))
    return b"\n".join(parts) + b"\n"


WASM_JS = r"""
const fs = require("fs"), path = require("path");
const w = require(path.resolve(process.argv[2], "spock_wasm.js"));
const src = fs.readFileSync(process.argv[3], "utf8"), lines = fs.readFileSync(process.argv[4], "utf8");
try {
  const r = w.trace(src, lines, JSON.stringify({ model: process.argv[5] }));
  const j = typeof r === "string" ? JSON.parse(r) : r;
  console.log("WASM " + ((j.outcome && j.outcome.kind) || "?") + " " + String((j.outcome && j.outcome.message) || "").slice(0, 160));
} catch (e) { console.log("WASM THREW " + e.constructor.name + " " + (e.name || "") + ": " + String(e.message).slice(0, 200)); }
"""


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("paths", nargs="+")
    ap.add_argument("--seeds", default="0:2000")
    ap.add_argument("--wasm", default=None)
    ap.add_argument("--jobs", type=int, default=4)
    ap.add_argument("--timeout", type=int, default=30)
    ap.add_argument("--max-rss-mb", type=int, default=2000)
    ap.add_argument("--max-distinct", default="200000")
    add_common_args(ap, "trace_mutate")
    a = ap.parse_args()
    isolate_cache()
    out = out_dir("trace_mutate", a.out)
    lo, hi = map(int, a.seeds.split(":"))
    # The base traces: counterexamples of every model that has one.
    bases = []
    for spec in specs_in(a.paths):
        for model in models_of(spec):
            d, code, err = run_json([a.spock, "check", spec, "--model", model, "--json", "--no-cache",
                                     "--max-distinct", a.max_distinct], 300)
            if d and d.get("trace"):
                lines = [{k: v for k, v in st.items() if k in ("action", "args", "state")} for st in d["trace"]]
                bases.append((spec, model, lines))
    print(f"{len(bases)} counterexamples to mutate", flush=True)
    js = os.path.join(out, "wasm_trace.cjs")
    open(js, "w").write(WASM_JS)

    def one(seed):
        r = random.Random(seed)
        spec, model, lines = bases[seed % len(bases)]
        data = encode(mutate(r, lines))
        path = os.path.join(out, f"t_{seed}.jsonl")
        open(path, "wb").write(data)
        code, text, err = run([a.spock, "trace", spec, path, "--model", model, "--json"], a.timeout,
                              max_rss_mb=a.max_rss_mb)
        try:
            report = json.loads(text)
        except ValueError:
            report = None
        try:
            msg = report.get("outcome", {}).get("message") or ""
        except AttributeError:
            msg = ""
        problems = []
        if code == "timeout" or code == "rss":
            problems.append(f"{code}")
        elif not isinstance(code, int) or wrong_exit(code, report):
            problems.append(f"exit {code}")
        if panicked(err) or "the engine failed" in msg:
            problems.append("panic: " + (msg or err.strip())[:200])
        if a.wasm:
            p = subprocess.run(["node", js, a.wasm, spec, path, model], capture_output=True, text=True, timeout=120)
            w = (p.stdout.strip() or p.stderr.strip()[-200:])
            if "RangeError" in w or "RuntimeError" in w or not w.startswith("WASM"):
                problems.append("wasm: " + w[:200])
        tag = f"exit {code}"
        if problems:
            return tag, f"FINDING seed {seed} {spec} --model {model}: {'; '.join(problems)} ({path})"
        os.remove(path)
        return tag, None

    bad, tally = 0, {}
    with cf.ThreadPoolExecutor(a.jobs) as pool:
        for tag, line in pool.map(one, range(lo, hi)):
            tally[tag] = tally.get(tag, 0) + 1
            if line:
                bad += 1
                print(line, flush=True)
    print(f"TRACE_MUTATE {hi - lo} seeds over {len(bases)} counterexamples, {bad} finding(s), "
          f"{dict(sorted(tally.items()))}, out {out}")
    sys.exit(1 if bad else 0)


if __name__ == "__main__":
    main()
