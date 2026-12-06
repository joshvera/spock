#!/usr/bin/env python3
"""Times spock builds against each other on a fixed set of models, and fails on a regression.

Each engine is a spock binary, optionally with environment settings: `NAME=BIN` or
`NAME=BIN,VAR=VALUE,...` (e.g. `plain=target/release/spock,SPOCK_PACK=0`). The first engine
is the reference. For every model and worker count, the engines take turns run by run, so a
change in the machine's load touches all of them, after one unmeasured warm-up each.

A run is the whole command, `spock check --json --no-cache`, timed with the wall clock; its
peak RSS is the child's `ru_maxrss` from wait4. Each run records the answer: outcome kind,
distinct states and depth (for `--cover`, the JSON minus `seconds`).

    python3 bench/perf/perf.py --engine ref=OLD --engine new=NEW \\
        --models bench/perf/models.txt --workers 1,4 --repeats 3 --out run.json

`--check` compares every engine with the reference (or only the `--gate` engines, for time
and memory) and exits 1 when any model:
- gives a different answer, or a run fails or times out;
- takes longer than the reference by more than `--max-time` (default 15%) and by more than
  `--min-seconds` (default 0.25 s, so tiny models' noise doesn't count);
- peaks higher than the reference by more than `--max-rss` (default 10%) and more than
  `--min-mb` (default 16 MB).

`--table` prints a Markdown table of the medians, per-model deltas, the geometric mean and
the worst case of each engine against the reference.
"""

import argparse
import json
import math
import os
import platform
import shlex
import signal
import subprocess
import sys
import tempfile
import time


def parse_engine(text):
    name, _, rest = text.partition("=")
    if not name or not rest:
        raise SystemExit(f"--engine wants NAME=BIN[,VAR=VALUE...], got {text!r}")
    binary, *settings = rest.split(",")
    env = {}
    for setting in settings:
        var, eq, value = setting.partition("=")
        if not eq:
            raise SystemExit(f"--engine {name}: {setting!r} is not VAR=VALUE")
        env[var] = value
    return {"name": name, "bin": os.path.abspath(binary), "env": env}


def parse_models(path, root):
    """Lines of `NAME SPEC MODEL [ARGS...]`; `#` starts a comment. SPEC is relative to the
    models file's directory's `root`, the repository by default."""
    models = []
    with open(path) as f:
        for line in f:
            line = line.split("#", 1)[0].strip()
            if not line:
                continue
            name, spec, model, *args = shlex.split(line)
            models.append({"name": name, "spec": os.path.join(root, spec), "model": model,
                           "args": args})
    return models


def run(cmd, env, timeout):
    """Runs `cmd` and returns its wall time, peak RSS in MB, exit code and output."""
    with tempfile.TemporaryFile() as out, tempfile.TemporaryFile() as err:
        start = time.monotonic()
        child = subprocess.Popen(cmd, stdout=out, stderr=err, env=env)
        deadline = start + timeout
        while True:
            pid, status, usage = os.wait4(child.pid, os.WNOHANG)
            if pid:
                break
            if time.monotonic() > deadline:
                child.send_signal(signal.SIGKILL)
                os.wait4(child.pid, 0)
                child.returncode = -9
                return {"timeout": True, "wall": timeout}
            time.sleep(0.002)
        wall = time.monotonic() - start
        child.returncode = os.waitstatus_to_exitcode(status)
        out.seek(0)
        err.seek(0)
        # ru_maxrss is KB on Linux, bytes on macOS.
        rss = usage.ru_maxrss / (1024 * 1024 if sys.platform == "darwin" else 1024)
        return {"wall": wall, "rss_mb": rss, "code": child.returncode,
                "out": out.read().decode(errors="replace"),
                "err": err.read().decode(errors="replace")[-2000:]}


# What runs must agree on by default: the report's verdict and counts, not fields a newer
# build may add.
ANSWER_KEYS = ("outcome", "distinct", "generated", "depth", "trace")


def answer(out, keys):
    """What a run must agree on: the report's `keys`, or with `keys` empty all of it but its
    timing and the fields that describe how the search ran rather than what it found."""
    try:
        report = json.loads(out)
    except ValueError:
        return None
    if keys:
        return {key: report.get(key) for key in keys}
    for key in ("seconds", "spec", "version", "seen_set", "distinct_by_depth"):
        report.pop(key, None)
    return report


def one(engine, model, workers, timeout, keys):
    cmd = [engine["bin"], "check", "--json", "--no-cache", "--workers", str(workers),
           "--model", model["model"], *model["args"], model["spec"]]
    env = dict(os.environ, **engine["env"])
    result = run(cmd, env, timeout)
    if "out" in result:
        result["answer"] = answer(result.pop("out"), keys)
    return result


def median(xs):
    xs = sorted(xs)
    n = len(xs)
    return xs[n // 2] if n % 2 else (xs[n // 2 - 1] + xs[n // 2]) / 2


def measure(args, engines, models):
    points = []
    for model in models:
        for workers in args.workers:
            runs = {e["name"]: [] for e in engines}
            if args.warmup:
                for engine in engines:
                    one(engine, model, workers, args.timeout, args.answer_keys)
            for _ in range(args.repeats):
                for engine in engines:
                    run_ = one(engine, model, workers, args.timeout, args.answer_keys)
                    runs[engine["name"]].append(run_)
            point = {"model": model["name"], "workers": workers, "engines": {}}
            for name, rs in runs.items():
                ok = [r for r in rs if not r.get("timeout") and r.get("code") == 0]
                answers = {json.dumps(r.get("answer"), sort_keys=True) for r in rs}
                point["engines"][name] = {
                    "runs": [{k: v for k, v in r.items() if k != "answer"} for r in rs],
                    "failed": len(ok) != len(rs),
                    "answer": rs[0].get("answer") if len(answers) == 1 else None,
                    "consistent": len(answers) == 1,
                    "wall": median([r["wall"] for r in ok]) if ok else None,
                    "rss_mb": median([r["rss_mb"] for r in ok]) if ok else None,
                }
            points.append(point)
            print(summary_line(point, engines[0]["name"]), file=sys.stderr, flush=True)
    return points


def summary_line(point, ref):
    parts = [f"{point['model']} {point['workers']}w:"]
    for name, e in point["engines"].items():
        if e["wall"] is None:
            parts.append(f"{name} FAILED")
        else:
            parts.append(f"{name} {e['wall']:.3f}s {e['rss_mb']:.0f}MB")
    return " ".join(parts)


def ratio(new, old):
    return new / old if old else float("nan")


def compare(points, ref, args):
    """Every engine's wrong answers, and the gated engines' regressions, against the
    reference."""
    problems = []
    for p in points:
        r = p["engines"][ref]
        for name, e in p["engines"].items():
            where = f"{p['model']} {p['workers']}w {name}"
            if e["failed"] or not e["consistent"]:
                problems.append(f"{where}: a run failed, timed out or answered differently")
                continue
            if name == ref or r["failed"]:
                continue
            if e["answer"] != r["answer"]:
                problems.append(f"{where}: answer differs from {ref}")
            if args.gate is not None and name not in args.gate:
                continue
            dt = e["wall"] - r["wall"]
            if dt > args.min_seconds and ratio(e["wall"], r["wall"]) > 1 + args.max_time:
                problems.append(f"{where}: {e['wall']:.2f}s vs {r['wall']:.2f}s "
                                f"(+{100 * (ratio(e['wall'], r['wall']) - 1):.0f}%)")
            dm = e["rss_mb"] - r["rss_mb"]
            if dm > args.min_mb and ratio(e["rss_mb"], r["rss_mb"]) > 1 + args.max_rss:
                problems.append(f"{where}: {e['rss_mb']:.0f} MB vs {r['rss_mb']:.0f} MB "
                                f"(+{100 * (ratio(e['rss_mb'], r['rss_mb']) - 1):.0f}%)")
    return problems


def pct(x):
    return f"{100 * (x - 1):+.1f}%"


def table(points, engines):
    ref = engines[0]["name"]
    others = [e["name"] for e in engines[1:]]
    head = ["Model", "Workers", f"{ref} s", f"{ref} MB"]
    for name in others:
        head += [f"{name} s", "time", f"{name} MB", "RSS"]
    lines = ["| " + " | ".join(head) + " |", "|" + "---|" * len(head)]
    ratios = {name: {"time": [], "rss": []} for name in others}
    for p in points:
        r = p["engines"][ref]
        if r["wall"] is None:
            lines.append(f"| {p['model']} | {p['workers']} | failed |")
            continue
        row = [p["model"], str(p["workers"]), f"{r['wall']:.3f}", f"{r['rss_mb']:.0f}"]
        for name in others:
            e = p["engines"][name]
            if e["wall"] is None:
                row += ["failed", "", "", ""]
                continue
            t, m = ratio(e["wall"], r["wall"]), ratio(e["rss_mb"], r["rss_mb"])
            ratios[name]["time"].append((t, p))
            ratios[name]["rss"].append((m, p))
            row += [f"{e['wall']:.3f}", pct(t), f"{e['rss_mb']:.0f}", pct(m)]
        lines.append("| " + " | ".join(row) + " |")
    lines.append("")
    for name in others:
        for what in ("time", "rss"):
            rs = ratios[name][what]
            if not rs:
                continue
            geo = math.exp(sum(math.log(x) for x, _ in rs) / len(rs))
            worst, wp = max(rs, key=lambda x: x[0])
            best, bp = min(rs, key=lambda x: x[0])
            lines.append(
                f"- {name} vs {ref}, {what}: geomean {pct(geo)}; worst {pct(worst)} "
                f"({wp['model']} {wp['workers']}w); best {pct(best)} "
                f"({bp['model']} {bp['workers']}w)")
    return "\n".join(lines)


def machine():
    info = {"platform": platform.platform(), "cpus": os.cpu_count(),
            "python": platform.python_version()}
    try:
        info["load"] = os.getloadavg()
    except OSError:
        pass
    return info


def main():
    ap = argparse.ArgumentParser(description=__doc__,
                                 formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--engine", action="append", required=True, type=parse_engine,
                    help="NAME=BIN[,VAR=VALUE...]; the first is the reference")
    ap.add_argument("--models", required=True, help="the models file")
    ap.add_argument("--root", default=None,
                    help="what SPEC paths are relative to (default: the repository)")
    ap.add_argument("--only", default=None, help="comma-separated model names to run")
    ap.add_argument("--workers", default="1,4",
                    type=lambda s: [int(w) for w in s.split(",")])
    ap.add_argument("--repeats", type=int, default=3)
    ap.add_argument("--warmup", type=lambda s: s != "no", default=True,
                    help="yes (default) or no")
    ap.add_argument("--timeout", type=float, default=900)
    ap.add_argument("--answer-keys", default=",".join(ANSWER_KEYS),
                    type=lambda s: [] if s == "all" else s.split(","),
                    help="report keys the engines must agree on, or `all` (default: %(default)s)")
    ap.add_argument("--out", help="write every run to this JSON file")
    ap.add_argument("--load", help="read runs from this JSON file instead of measuring")
    ap.add_argument("--table", action="store_true", help="print a Markdown table")
    ap.add_argument("--check", action="store_true", help="exit 1 on a regression")
    ap.add_argument("--gate", default=None, type=lambda s: s.split(","),
                    help="comma-separated engines whose time and RSS --check gates "
                         "(default: all); every engine's answers are checked")
    ap.add_argument("--max-time", type=float, default=0.15)
    ap.add_argument("--min-seconds", type=float, default=0.25)
    ap.add_argument("--max-rss", type=float, default=0.10)
    ap.add_argument("--min-mb", type=float, default=16)
    args = ap.parse_args()

    here = os.path.dirname(os.path.abspath(__file__))
    root = args.root or os.path.dirname(os.path.dirname(here))
    engines = args.engine
    if len({e["name"] for e in engines}) != len(engines):
        raise SystemExit("engine names must differ")
    if args.gate and set(args.gate) - {e["name"] for e in engines[1:]}:
        raise SystemExit(f"--gate names no compared engine: {args.gate}")
    if args.load:
        with open(args.load) as f:
            points = json.load(f)["points"]
    else:
        models = parse_models(args.models, root)
        if args.only:
            wanted = args.only.split(",")
            unknown = set(wanted) - {m["name"] for m in models}
            if unknown:
                raise SystemExit(f"--only names unknown models: {sorted(unknown)}")
            models = [m for m in models if m["name"] in wanted]
        points = measure(args, engines, models)
        if args.out:
            with open(args.out, "w") as f:
                json.dump({"machine": machine(), "engines": engines,
                           "config": {k: v for k, v in vars(args).items() if k != "engine"},
                           "points": points}, f, indent=1)
    if args.table:
        print(table(points, engines))
    if args.check:
        problems = compare(points, engines[0]["name"], args)
        for problem in problems:
            print(f"REGRESSION {problem}")
        if problems:
            sys.exit(1)
        print(f"no regression past +{100 * args.max_time:.0f}% time or "
              f"+{100 * args.max_rss:.0f}% RSS")


if __name__ == "__main__":
    main()
