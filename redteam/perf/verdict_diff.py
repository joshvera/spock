#!/usr/bin/env python3
"""Check that two spock builds give the same answers: verdict, distinct and generated
state counts, and depth, on the fasttlc benchmark's 14 models and on any extra
`SPEC:MODEL` pairs (the testbeds' specs, say). A performance change must change none of
them.

    redteam/perf/verdict_diff.py BASELINE CANDIDATE [--workers 1,4] [--cover actions,guards]
        [--root SPOCK_CHECKOUT] [--extra SPEC:MODEL ...] [--timeout SECONDS]

Each check runs with `--json --no-cache`. With `--cover MODE`, it also compares that
mode's report: the counts, and the coverage section with each witness's length (which
witness a search finds first may legitimately differ only if counts differ, so both are
compared). Exits 1 on any difference and prints a table either way.
"""

import argparse
import json
import subprocess
import sys
import time
from pathlib import Path

# The fasttlc comparison's models (project fasttlc-bench/matrix.sh): spec stem, model.
BENCH = [
    "tcommit:three_rms",
    "two_phase:three_rms",
    "paxos:three_acceptors",
    "vote_proof:three_acceptors",
    "game_of_life:four_by_four",
    "paxos:three_ballots",
    "bakery:two_procs",
    "lamport_mutex:three_procs",
    "multi_paxos:small",
    "sailfish:three_nodes",
    "paxos_commit:two_rms",
    "cf1s_folklore:four_procs",
    "slush:medium",
    "boulanger:three_procs",
]


def run(binary, spec, model, workers, cover, timeout):
    args = [binary, "check", str(spec), "--model", model, "--json", "--no-cache"]
    args += ["--workers", str(workers)]
    if cover:
        args += ["--cover", cover]
    start = time.monotonic()
    try:
        out = subprocess.run(args, capture_output=True, text=True, timeout=timeout)
    except subprocess.TimeoutExpired:
        return {"error": f"timeout after {timeout} s"}, timeout
    took = time.monotonic() - start
    try:
        report = json.loads(out.stdout)
    except json.JSONDecodeError:
        return {"error": f"exit {out.returncode}: {out.stderr.strip()[-300:]}"}, took
    return report, took


def key(report):
    """What must not change: the outcome and the search's size, and any coverage."""
    if "error" in report:
        return report
    k = {
        "outcome": report.get("outcome", {}).get("kind"),
        "distinct": report.get("distinct"),
        "generated": report.get("generated"),
        "depth": report.get("depth"),
        "trace_len": len(report.get("trace") or []),
    }
    cov = report.get("coverage")
    if cov is not None:
        summary = {}
        for name, value in cov.items():
            if isinstance(value, list):
                summary[name] = sorted(
                    json.dumps(_shape(v), sort_keys=True) for v in value
                )
            else:
                summary[name] = value
        k["coverage"] = summary
    return k


def _shape(entry):
    """A coverage entry with each trace replaced by its length."""
    if isinstance(entry, dict):
        return {
            k: (len(v) if k == "trace" and isinstance(v, list) else _shape(v))
            for k, v in entry.items()
        }
    return entry


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("baseline")
    ap.add_argument("candidate")
    ap.add_argument("--root", default=Path(__file__).resolve().parents[2])
    ap.add_argument("--workers", default="1,4")
    ap.add_argument("--cover", default="", help="comma list, e.g. actions,guards")
    ap.add_argument("--extra", nargs="*", default=[], help="SPEC_PATH:MODEL pairs")
    ap.add_argument("--no-bench", action="store_true")
    ap.add_argument("--timeout", type=int, default=900)
    a = ap.parse_args()

    root = Path(a.root)
    cases = [] if a.no_bench else [
        (root / "specs" / f"{s.split(':')[0]}.spock", s.split(":")[1]) for s in BENCH
    ]
    cases += [(Path(e.rsplit(":", 1)[0]), e.rsplit(":", 1)[1]) for e in a.extra]
    modes = [None] + [m for m in a.cover.split(",") if m]
    workers = [int(w) for w in a.workers.split(",")]

    differ = 0
    print("| spec | model | mode | workers | baseline | candidate | distinct | outcome | same |")
    print("|---|---|---|---:|---:|---:|---:|---|---|")
    for spec, model in cases:
        for mode in modes:
            for w in workers:
                ra, ta = run(a.baseline, spec, model, w, mode, a.timeout)
                rb, tb = run(a.candidate, spec, model, w, mode, a.timeout)
                ka, kb = key(ra), key(rb)
                same = ka == kb
                differ += not same
                print(
                    f"| {spec.stem} | {model} | {mode or 'check'} | {w} | {ta:.2f} s | "
                    f"{tb:.2f} s | {ka.get('distinct', '-')} | "
                    f"{ka.get('outcome', ka.get('error', '-'))} | {'yes' if same else 'NO'} |",
                    flush=True,
                )
                if not same:
                    print(f"  baseline:  {json.dumps(ka, sort_keys=True)[:2000]}", file=sys.stderr)
                    print(f"  candidate: {json.dumps(kb, sort_keys=True)[:2000]}", file=sys.stderr)
    print(f"\n{differ} differ")
    sys.exit(1 if differ else 0)


if __name__ == "__main__":
    main()
