#!/usr/bin/env python3
"""engine_ab.py BIN_A BIN_B [BIN..] [--rounds 4] [--workers 12] [--case FILE:MODEL ...]

Wall time of `spock check --no-cache --json` for each binary on each case, rounds rotated so
no binary always runs first, one JSON line per run (with the load average), then medians. The
answers (outcome, distinct, generated) must agree across binaries, or it exits 1.

The default cases are the engine's inline-coordinator gate (bc94ff5, 64586e4, c765f59): a narrow
frontier with heavy branching (perf/narrow_branchy), the same work on a wide frontier
(perf/wide_branchy), a 20,001-level chain (gpu/models/chain20000) and specs/inner_serial mc.
Run from the repository root, on a quiet machine; copy the binaries to ~/.cache/spock/ first.
"""
import argparse, json, os, statistics, subprocess, sys, time

RT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))  # redteam/
sys.path.insert(0, RT)
from common import raw_command

DEFAULT = [f"{RT}/perf/narrow_branchy.spock:m", f"{RT}/perf/wide_branchy.spock:m",
           f"{RT}/gpu/models/chain20000.spock:m", "specs/inner_serial.spock:mc"]

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("bins", nargs="+")
    ap.add_argument("--rounds", type=int, default=4)
    ap.add_argument("--workers", type=int, default=12)
    ap.add_argument("--case", action="append")
    ap.add_argument("--timeout", type=int, default=300)
    a = ap.parse_args()
    cases = a.case or DEFAULT
    walls, answers, bad = {}, {}, False
    for case in cases:
        f, m = case.rsplit(":", 1)
        for r in range(a.rounds):
            k = r % len(a.bins)
            for b in a.bins[k:] + a.bins[:k]:
                cmd = raw_command([b, "check", f, "--model", m, "--no-cache", "--json",
                                   "--workers", str(a.workers)])
                t = time.perf_counter()
                p = subprocess.run(cmd, capture_output=True, text=True, timeout=a.timeout)
                w = time.perf_counter() - t
                try:
                    d = json.loads(p.stdout)
                    ans = (d["outcome"]["kind"], d["distinct"], d["generated"])
                except (ValueError, KeyError):
                    ans = ("rc=%d" % p.returncode, p.stderr.strip()[-120:])
                print(json.dumps({"bin": b, "case": case, "round": r, "wall_s": round(w, 3),
                                  "answer": ans, "load": round(os.getloadavg()[0], 1)}), flush=True)
                walls.setdefault((case, b), []).append(w)
                answers.setdefault(case, set()).add(ans)
    for case in cases:
        line = "  ".join(f"{os.path.basename(b)} {statistics.median(walls[(case, b)]):.3f} s"
                         for b in a.bins)
        same = len(answers[case]) == 1
        bad |= not same
        print(f"{case}: {line}{'' if same else '  ANSWERS DIFFER ' + str(answers[case])}")
    sys.exit(1 if bad else 0)

if __name__ == "__main__":
    main()
