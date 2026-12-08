#!/usr/bin/env python3
"""Check that two spock builds give the same answers: verdict, distinct and generated
state counts, and depth, on the fasttlc benchmark's 14 models and on any extra
`SPEC:MODEL` pairs (the testbeds' specs, say). A performance change must change none of
them.

    redteam/perf/verdict_diff.py BASELINE CANDIDATE [--workers 1,4] [--cover actions,guards]
        [--root SPOCK_CHECKOUT] [--extra SPEC:MODEL ...] [--timeout SECONDS]
        [--baseline-env KEY=VALUE ...] [--baseline-sub NEW_PREFIX=OLD_PREFIX ...]

The same binary twice with `--baseline-env SPOCK_PACK=0` checks packed seen sets against
plain ones in every mode, `--cover` included, which an older baseline may not have.

Each check runs with `--json --no-cache`. With `--cover MODE`, it also compares that
mode's report: the counts, and the coverage section with each witness's length (which
witness a search finds first may legitimately differ only if counts differ, so both are
compared). Exits 1 on any difference, and on any run that errors or times out on either
side, even the same error on both (a check that never ran proves nothing). The one
exception is `--newer-than-baseline FILE`: `SPEC_STEM:MODEL` lines (`#` comments) the
baseline can't read because they use newer syntax; there only the candidate must succeed.
Where the language changed (RFD0019's `exists`, RFD0018's `Nat`), `--baseline-sub
NEW=OLD` runs the baseline on the same model in an older checkout instead: a spec path
starting with NEW is read from OLD for the baseline (`spock/=baseline-src/`), so a
migrated spec must still give its pre-migration answers. Prints a table either way.
"""

import argparse
import json
import os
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


# Coverage keys that describe the model, not the search, and may be new in a candidate, and
# `seconds`, the cover passes' time, which differs run to run.
IGNORED = {"hidden", "seconds"}


def run(binary, spec, model, workers, cover, timeout, env=None):
    args = [binary, "check", str(spec), "--model", model, "--json", "--no-cache"]
    args += ["--workers", str(workers)]
    if cover:
        args += ["--cover", cover]
    start = time.monotonic()
    try:
        out = subprocess.run(
            args, capture_output=True, text=True, timeout=timeout, env={**os.environ, **(env or {})}
        )
    except subprocess.TimeoutExpired:
        return {"error": f"timeout after {timeout} s"}, timeout
    took = time.monotonic() - start
    try:
        report = json.loads(out.stdout)
    except json.JSONDecodeError:
        return {"error": f"exit {out.returncode}: {out.stderr.strip()[-300:]}"}, took
    outcome = report.get("outcome") or {}
    if outcome.get("kind") == "error":
        return {"error": f"spock error: {str(outcome.get('message'))[:300]}"}, took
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
            if name in IGNORED:
                continue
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
    ap.add_argument(
        "--baseline-env",
        nargs="*",
        default=[],
        help="KEY=VALUE set only for the baseline, e.g. SPOCK_PACK=0 to diff one build "
        "with packed seen sets off",
    )
    ap.add_argument(
        "--newer-than-baseline",
        default=None,
        help="file of SPEC_STEM:MODEL lines the baseline can't read; only the candidate "
        "must succeed on them",
    )
    ap.add_argument(
        "--baseline-sub",
        nargs="*",
        default=[],
        help="NEW=OLD path prefixes: the baseline reads a spec under NEW from OLD, an "
        "older checkout in the syntax it knows",
    )
    a = ap.parse_args()
    subs = [kv.split("=", 1) for kv in a.baseline_sub]

    def baseline_spec(spec):
        for new, old in subs:
            if str(spec).startswith(new):
                return Path(old + str(spec)[len(new):])
        return spec

    newer = set()
    if a.newer_than_baseline:
        for line in Path(a.newer_than_baseline).read_text().splitlines():
            line = line.split("#", 1)[0].strip()
            if line:
                newer.add(line)
    base_env = dict(kv.split("=", 1) for kv in a.baseline_env)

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
                ra, ta = run(a.baseline, baseline_spec(spec), model, w, mode, a.timeout, base_env)
                rb, tb = run(a.candidate, spec, model, w, mode, a.timeout)
                ka, kb = key(ra), key(rb)
                if f"{spec.stem}:{model}" in newer:
                    same = "error" not in kb
                    ka = {"distinct": "(newer)", "outcome": "(baseline skipped)"}
                else:
                    same = ka == kb and "error" not in ka and "error" not in kb
                differ += not same
                print(
                    f"| {spec.stem} | {model} | {mode or 'check'} | {w} | {ta:.2f} s | "
                    f"{tb:.2f} s | {ka.get('distinct', '-')} | "
                    f"{ka.get('outcome', ka.get('error', '-'))} | {'yes' if same else 'NO'} |",
                    flush=True,
                )
                if not same:
                    for field in sorted(set(ka) | set(kb)):
                        va, vb = ka.get(field), kb.get(field)
                        if va != vb:
                            print(f"  {field}: baseline {json.dumps(va)[:300]}", file=sys.stderr)
                            print(f"  {field}: candidate {json.dumps(vb)[:300]}", file=sys.stderr)
    print(f"\n{differ} differ")
    sys.exit(1 if differ else 0)


if __name__ == "__main__":
    main()
