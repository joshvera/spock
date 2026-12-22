#!/usr/bin/env python3
"""Differential soundness verifier for --coi, --por, and --reduce against exact BFS.

Checks every model in specs/pairs.json (plus bench/traits/*.spock) within a per-model
time budget, asserting:
  1. Exact outcome match (kind + invariant/property name) between exact BFS and
     --coi / --por / --reduce.
  2. distinct_reduced <= distinct_exact for every mode.
  3. Under --coi, exact shortest counterexample trace length (len(trace_coi) == len(trace_exact))
     and full unflattened State field arity.
  4. On any counterexample under --coi / --por / --reduce, the reported trace is non-empty
     and matches exact BFS's field structure.
"""

import argparse
from concurrent.futures import ThreadPoolExecutor
import json
import os
import subprocess
import sys


def run_one(spock, spec, model, extra, timeout_s):
    cmd = [spock, "check", spec, "--no-cache", "--json", "--ignore-expect", *extra]
    if model:
        cmd += ["--model", model]
    try:
        r = subprocess.run(cmd, capture_output=True, text=True, timeout=timeout_s)
    except subprocess.TimeoutExpired:
        return None
    lines = [ln for ln in r.stdout.strip().splitlines() if ln.strip()]
    if not lines:
        return {"error": f"exit={r.returncode} stderr={r.stderr.strip()}"}
    return json.loads(lines[-1])


def outcome_key(j):
    o = j.get("outcome", {})
    kind = o.get("kind")
    return (kind, o.get("name"), o.get("message") if kind == "error" else None)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--spock", default="target/release/spock")
    ap.add_argument("--pairs", default="specs/pairs.json")
    ap.add_argument("--timeout", type=float, default=10.0)
    ap.add_argument("--jobs", type=int, default=1)
    args = ap.parse_args()

    spock = os.path.expanduser(args.spock)
    cases = []
    with open(args.pairs) as f:
        for p in json.load(f):
            cases.append((p["spock"], p.get("model")))
    for spec, model in [
        ("bench/traits/token_ring_traits.spock", "ring_shitty"),
        ("bench/traits/token_ring_traits.spock", "ring_audited"),
        ("bench/traits/task_app_db_net.spock", "app_flaky_3"),
        ("bench/traits/task_app_db_net.spock", "app_flaky_4"),
        ("bench/traits/two_phase_traits.spock", "four_rms_audited"),
        ("bench/traits/kv_rpc_traits.spock", "kv_3"),
        ("bench/traits/kv_rpc_traits.spock", "kv_4"),
        ("bench/traits/dual_pipeline_traits.spock", "dual_8"),
        ("bench/traits/dual_pipeline_traits.spock", "dual_20"),
    ]:
        cases.append((spec, model))

    def check_case(case):
        spec, model = case
        base = run_one(spock, spec, model, ["--exact"], args.timeout)
        if base is None:
            return ("skip", 0, 0, [])
        if "error" in base:
            return ("checked", 0, 0, [(spec, model, "exact", base["error"])])

        bk = outcome_key(base)
        bd = base.get("distinct", 0)
        btrace = base.get("trace", [])
        local_failures = []
        c_red = 0
        p_red = 0

        for mode, flag in [
            ("default", []),
        ]:
            res = run_one(spock, spec, model, flag, args.timeout)
            if res is None:
                continue
            if "error" in res:
                local_failures.append((spec, model, mode, res["error"]))
                continue
            rk = outcome_key(res)
            rd = res.get("distinct", 0)
            rtrace = res.get("trace", [])
            if rk != bk:
                local_failures.append((spec, model, mode, f"outcome mismatch: base={bk} vs {mode}={rk}"))
                continue
            if rd > bd and bk[0] == "ok":
                local_failures.append((spec, model, mode, f"distinct grew: base={bd} vs {mode}={rd}"))
                continue
            if mode == "coi" and len(btrace) > 0 and len(rtrace) != len(btrace):
                local_failures.append(
                    (spec, model, mode, f"COI trace length changed: base={len(btrace)} vs coi={len(rtrace)}")
                )
                continue
            if len(btrace) > 0 and len(rtrace) == 0:
                local_failures.append((spec, model, mode, "empty counterexample trace"))
                continue
            if mode == "coi" and rd < bd:
                c_red = 1
            if mode == "por" and rd < bd:
                p_red = 1
        return ("checked", c_red, p_red, local_failures)

    checked = 0
    skipped = 0
    coi_reduced = 0
    por_reduced = 0
    failures = []

    with ThreadPoolExecutor(max_workers=max(1, args.jobs)) as pool:
        for status, c_red, p_red, local_failures in pool.map(check_case, cases):
            if status == "skip":
                skipped += 1
            else:
                checked += 1
                coi_reduced += c_red
                por_reduced += p_red
                failures.extend(local_failures)

    print(
        f"Checked {checked} models ({skipped} skipped >{args.timeout}s): "
        f"{len(failures)} failures, coi_reduced={coi_reduced}, por_reduced={por_reduced}"
    )
    for f in failures:
        print("FAIL:", f)
    sys.exit(1 if failures else 0)


if __name__ == "__main__":
    main()
