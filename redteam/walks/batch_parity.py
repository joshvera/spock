#!/usr/bin/env python3
"""Batched walks give each walk the report it gets alone, and cost one goal generation.

For each SPEC:MODEL, runs `spock check --cover F --walk-seed S` once per seed and
`--walk-seeds A..B` once, with the same steps and weights, and compares the reports walk by
walk (without `seconds`). Prints both wall times.

Usage: python3 -I redteam/walks/batch_parity.py SPOCK SPEC:MODEL... [--seeds A..B]
       [--steps N] [--weight ACTION=N]... [--families guards,writes,conditions]
"""
import json
import os
import subprocess
import sys
import time
from concurrent.futures import ThreadPoolExecutor


def timeless(v):
    v.pop("seconds", None)
    if isinstance(v.get("coverage"), dict):
        v["coverage"].pop("seconds", None)
    return v


def reached(cov):
    """The ids of the goals a full report gives as reached (what --walk-brief lists)."""
    ids = [a["id"] for a in cov.get("actions", [])]
    for fam in ("guards", "writes"):
        ids += [g["id"] for g in cov.get(fam) or [] if g.get("status") == "reached"]
    for d in cov.get("conditions") or []:
        ids += [r["id"] for r in d.get("rows", []) if r.get("status") == "reached"]
    return sorted(ids)


def main():
    argv = sys.argv[1:]
    opts = {"--seeds": "0..20", "--steps": "60", "--families": "guards,writes,conditions"}
    weights = []
    rest = []
    i = 0
    while i < len(argv):
        if argv[i] in opts:
            opts[argv[i]] = argv[i + 1]
            i += 2
        elif argv[i] == "--weight":
            weights += ["--walk-weight", argv[i + 1]]
            i += 2
        else:
            rest.append(argv[i])
            i += 1
    spock, targets = rest[0], rest[1:]
    a, b = (int(x) for x in opts["--seeds"].split(".."))
    common = ["--cover", opts["--families"], "--walk-steps", opts["--steps"], *weights]
    failed = 0
    for t in targets:
        spec, model = t.split(":")
        base = [spock, "check", "--json", "--no-cache", "--model", model, *common]
        start = time.time()
        out = subprocess.run([*base, "--walk-seeds", f"{a}..{b}", spec], capture_output=True)
        batch_s = time.time() - start
        batch = [timeless(json.loads(l)) for l in out.stdout.decode().splitlines()]

        start = time.time()
        out_b = subprocess.run(
            [*base, "--walk-seeds", f"{a}..{b}", "--walk-brief", spec], capture_output=True
        )
        brief_s = time.time() - start
        brief = [json.loads(l) for l in out_b.stdout.decode().splitlines()]
        out_u = subprocess.run(
            [*base, "--walk-seeds", f"{a}..{b}", "--walk-brief", spec],
            capture_output=True,
            env={**os.environ, "SPOCK_GATES": "0"},
        )
        ungated = [json.loads(l) for l in out_u.stdout.decode().splitlines()]
        gate_differ = [a + k for k, (x, y) in enumerate(zip(brief, ungated)) if x != y]
        if len(brief) != len(ungated):
            gate_differ.append(f"{len(ungated)} ungated lines for {len(brief)}")
        brief_differ = [
            a + k
            for k, (x, y) in enumerate(zip(batch, brief))
            if sorted(y["reached"]) != reached(x.get("coverage") or {}) or y["walk"] != x["walk"]
        ]
        if len(brief) != len(batch):
            brief_differ.append(f"{len(brief)} brief lines for {len(batch)}")

        def one(seed):
            o = subprocess.run([*base, "--walk-seed", str(seed), spec], capture_output=True)
            return o.returncode, timeless(json.loads(o.stdout))

        start = time.time()
        with ThreadPoolExecutor(1) as pool:
            alone = list(pool.map(one, range(a, b)))
        alone_s = time.time() - start
        differ = [a + k for k, (x, (_, y)) in enumerate(zip(batch, alone)) if x != y]
        if len(batch) != len(alone):
            differ.append(f"{len(batch)} lines for {len(alone)} seeds")
        codes = {c for c, _ in alone} | {out.returncode}
        failed += bool(differ) + bool(brief_differ) + bool(gate_differ)
        print(
            f"{t}: {b - a} walks; batch {batch_s:.2f} s, brief {brief_s:.2f} s, "
            f"one call per walk {alone_s:.2f} s "
            f"({alone_s / max(batch_s, 1e-9):.0f}x); exit codes {sorted(codes)}; "
            f"{'differ at ' + str(differ[:5]) if differ else 'identical'}; brief "
            f"{'differs at ' + str(brief_differ[:5]) if brief_differ else 'agrees'}; ungated "
            f"{'differs at ' + str(gate_differ[:5]) if gate_differ else 'agrees'}"
        )
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
