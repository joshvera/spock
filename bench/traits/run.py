#!/usr/bin/env python3
"""Reproducible A/B benchmark harness for trait-aware engine optimizations.

Alternates baseline and candidate binaries run-by-run (after one unmeasured warmup)
to cancel machine load drift, and writes raw provenance + samples to JSON.

Usage:
  python3 bench/traits/run.py \\
    --baseline ~/.cache/spock/spock-75de712 --baseline-commit 75de712 \\
    --spock ~/.cache/spock/spock-23e3ff2 --spock-commit 23e3ff2 \\
    --repeats 5 --out bench/results/2026-12-10-23e3ff2-traits.json
"""

import argparse
import datetime
import json
import os
import platform
import statistics
import subprocess
import time


EXPLICIT_CASES = [
    ("bench/traits/token_ring_traits.spock", "ring_shitty"),
    ("bench/traits/token_ring_traits.spock", "ring_audited"),
    ("bench/traits/task_app_db_net.spock", "app_flaky_4"),
    ("bench/traits/task_app_db_net.spock", "app_flaky_5"),
    ("bench/traits/two_phase_traits.spock", "four_rms_audited"),
    ("bench/traits/kv_rpc_traits.spock", "kv_3"),
    ("bench/traits/kv_rpc_traits.spock", "kv_4"),
    ("bench/traits/dual_pipeline_traits.spock", "dual_20"),
    ("bench/traits/dual_pipeline_traits.spock", "dual_50"),
]

GPU_CASES = [
    ("bench/traits/token_ring_traits.spock", "ring_shitty"),
    ("bench/traits/token_ring_traits.spock", "ring_audited"),
    ("bench/traits/task_app_db_net.spock", "app_flaky_4"),
    ("bench/traits/task_app_db_net.spock", "app_flaky_5"),
    ("bench/traits/two_phase_traits.spock", "four_rms_audited"),
    ("bench/traits/kv_rpc_traits.spock", "kv_4"),
    ("bench/traits/dual_pipeline_traits.spock", "dual_50"),
]

PROVE_CASES = [
    ("bench/traits/two_phase_traits.spock", "prove_setnet"),
    ("bench/traits/two_phase_traits.spock", "prove_audited"),
]

SYMBOLIC_CASES = [
    ("bench/traits/token_ring_traits.spock", "ring_shitty", 6),
    ("bench/traits/task_app_db_net.spock", "app_flaky_4", 6),
    ("bench/traits/kv_rpc_traits.spock", "kv_3", 6),
]


def machine_info():
    cpu = platform.processor()
    try:
        cpu = subprocess.check_output(
            ["sysctl", "-n", "machdep.cpu.brand_string"], text=True
        ).strip()
    except Exception:
        pass
    return {
        "os": platform.platform(),
        "arch": platform.machine(),
        "cpu": cpu,
        "cores": os.cpu_count(),
        "loadavg": list(os.getloadavg()) if hasattr(os, "getloadavg") else None,
    }


def invoke(cmd):
    t0 = time.perf_counter()
    res = subprocess.run(cmd, capture_output=True, text=True)
    wall_ms = (time.perf_counter() - t0) * 1000.0
    lines = [ln for ln in res.stdout.strip().splitlines() if ln.strip()]
    if res.returncode not in (0, 15) or not lines:
        raise RuntimeError(f"command failed ({res.returncode}): {cmd}\n{res.stderr}")
    payload = json.loads(lines[-1])
    return payload, res.stderr.strip(), wall_ms


def measure_alternating(variants, repeats):
    """Warms each variant once, then alternates variants across `repeats` rounds."""
    for _, cmd in variants:
        invoke(cmd)
    samples = {name: [] for name, _ in variants}
    meta = {}
    for _ in range(repeats):
        for name, cmd in variants:
            payload, stderr, wall_ms = invoke(cmd)
            engine_ms = payload.get("seconds", wall_ms / 1000.0) * 1000.0
            samples[name].append({"engine_ms": round(engine_ms, 3), "wall_ms": round(wall_ms, 3)})
            meta[name] = (payload, stderr)
    out = {}
    for name, _ in variants:
        payload, stderr = meta[name]
        eng = [s["engine_ms"] for s in samples[name]]
        wall = [s["wall_ms"] for s in samples[name]]
        entry = {
            "median_engine_ms": round(statistics.median(eng), 3),
            "median_wall_ms": round(statistics.median(wall), 3),
            "samples": samples[name],
            "outcome": payload.get("outcome", {}).get("kind"),
        }
        for k in ("distinct", "generated", "depth", "obligations", "proved"):
            if k in payload:
                entry[k] = payload[k]
        if stderr:
            entry["note"] = stderr
        out[name] = entry
    return out


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--baseline", required=True)
    ap.add_argument("--baseline-commit", required=True)
    ap.add_argument("--spock", required=True)
    ap.add_argument("--spock-commit", required=True)
    ap.add_argument("--repeats", type=int, default=5)
    ap.add_argument("--symbolic-repeats", type=int, default=3)
    ap.add_argument("--out", required=True)
    args = ap.parse_args()

    base = os.path.expanduser(args.baseline)
    spock = os.path.expanduser(args.spock)

    data = {
        "timestamp": datetime.datetime.now(datetime.timezone.utc).isoformat(),
        "baseline_commit": args.baseline_commit,
        "spock_commit": args.spock_commit,
        "repeats": args.repeats,
        "symbolic_repeats": args.symbolic_repeats,
        "machine": machine_info(),
        "explicit_cpu_1w": [],
        "metal_gpu": [],
        "smt_prove": [],
        "smt_symbolic": [],
    }

    for spec, model in EXPLICIT_CASES:
        variants = [
            ("baseline", [base, "check", spec, "--model", model, "--workers", "1", "--no-cache", "--json"]),
            ("sroa_exact", [spock, "check", spec, "--model", model, "--workers", "1", "--no-cache", "--json", "--exact"]),
            ("coi", [spock, "check", spec, "--model", model, "--workers", "1", "--no-cache", "--json", "--coi", "--no-por"]),
            ("por", [spock, "check", spec, "--model", model, "--workers", "1", "--no-cache", "--json", "--no-coi", "--por"]),
            ("reduce", [spock, "check", spec, "--model", model, "--workers", "1", "--no-cache", "--json"]),
        ]
        res = measure_alternating(variants, args.repeats)
        assert res["baseline"]["distinct"] == res["sroa_exact"]["distinct"], f"exact parity mismatch on {model}"
        data["explicit_cpu_1w"].append({"spec": spec, "model": model, "results": res})
        print(f"[CPU ] {model:18} base={res['baseline']['distinct']:>7} ({res['baseline']['median_engine_ms']:6.2f}ms) sroa={res['sroa_exact']['median_engine_ms']:6.2f}ms coi={res['coi']['distinct']:>7} ({res['coi']['median_engine_ms']:5.2f}ms) por={res['por']['distinct']:>7} ({res['por']['median_engine_ms']:5.2f}ms) red={res['reduce']['distinct']:>7} ({res['reduce']['median_engine_ms']:5.2f}ms)")

    for spec, model in GPU_CASES:
        variants = [
            ("baseline_gpu", [base, "check", spec, "--model", model, "--gpu", "--no-cache", "--json"]),
            ("sroa_gpu", [spock, "check", spec, "--model", model, "--gpu", "--exact", "--no-cache", "--json"]),
            ("coi_gpu", [spock, "check", spec, "--model", model, "--gpu", "--no-cache", "--json"]),
        ]
        res = measure_alternating(variants, args.repeats)
        data["metal_gpu"].append({"spec": spec, "model": model, "results": res})
        print(f"[GPU ] {model:18} base={res['baseline_gpu'].get('note','')} | sroa={res['sroa_gpu'].get('note','')} | coi={res['coi_gpu'].get('note','')}")

    for spec, model in PROVE_CASES:
        variants = [
            ("baseline", [base, "prove", spec, "--model", model, "--no-cache", "--json"]),
            ("optimized", [spock, "prove", spec, "--model", model, "--no-cache", "--json"]),
        ]
        res = measure_alternating(variants, args.repeats)
        data["smt_prove"].append({"spec": spec, "model": model, "results": res})
        b, n = res["baseline"], res["optimized"]
        print(f"[SMT ] {model:18} base={b['obligations']} obl ({b['median_engine_ms']:.2f}ms) -> new={n['obligations']} obl ({n['median_engine_ms']:.2f}ms) = {b['median_engine_ms']/n['median_engine_ms']:.1f}x")

    for spec, model, depth in SYMBOLIC_CASES:
        variants = [
            ("baseline", [base, "check", spec, "--model", model, "--symbolic", "--depth", str(depth), "--no-cache", "--json"]),
            ("optimized", [spock, "check", spec, "--model", model, "--symbolic", "--depth", str(depth), "--no-cache", "--json"]),
        ]
        res = measure_alternating(variants, args.symbolic_repeats)
        data["smt_symbolic"].append({"spec": spec, "model": model, "depth": depth, "results": res})
        b, n = res["baseline"], res["optimized"]
        print(f"[BMC ] {model:18} d={depth} base={b['median_engine_ms']/1000:.3f}s -> new={n['median_engine_ms']/1000:.3f}s = {b['median_engine_ms']/n['median_engine_ms']:.2f}x")

    os.makedirs(os.path.dirname(args.out), exist_ok=True)
    with open(args.out, "w") as f:
        json.dump(data, f, indent=2)
    print(f"\nWrote {args.out}")


if __name__ == "__main__":
    main()
