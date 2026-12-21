#!/usr/bin/env python3
"""capped_diff.py SPOCK SPEC[:MODEL,...]... [--cap-mb 4000] [--secs 60] [--out OUT.jsonl]

For specs that may blow up while `--gpu` lowers or emits them (P1-V and its residual): each
model through `spock check --json --no-cache`, then `spock check --gpu --json --no-cache` in
the GPU slot (slot.py) under rsscap.py, which kills the run's process group once its RSS passes
CAP_MB or it runs SECS. A spec without `:MODEL,...` runs every model it declares.

One JSON line per model: the CPU's outcome and wall clock, the GPU run's wall clock, peak RSS
and whether it was killed, its `spock:` note, and whether both JSON reports agree but for
`seconds`. A model that was killed or disagrees fails the run (exit 1). On macOS a spec holding the
marker GPU-UNSAFE-ON-METAL (a dispatch long enough to trip the watchdog, P1-W) is skipped
unless --force.
"""
import argparse, json, os, re, subprocess, sys, time

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import slot  # noqa: E402
sys.path.insert(0, os.path.join(HERE, ".."))
from common import raw_command, without_assessment  # noqa: E402

RSSCAP = os.path.join(HERE, "rsscap.py")
RSS_LINE = re.compile(r"rsscap: rc=(-?\d+) peak_mb=(\d+) secs=([\d.]+) killed=(\w+)")


def models_of(path):
    return re.findall(r"^model\s+(\w+)", open(path).read(), re.M)


def report(out):
    try:
        d = without_assessment(json.loads(out))
    except ValueError:
        return None
    d.pop("seconds", None)
    return d


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("spock")
    ap.add_argument("specs", nargs="+")
    ap.add_argument("--cap-mb", type=int, default=4000)
    ap.add_argument("--secs", type=float, default=60)
    ap.add_argument("--cpu-timeout", type=float, default=120)
    ap.add_argument("--out")
    ap.add_argument("--force", action="store_true", help="run GPU-UNSAFE-ON-METAL specs on macOS too")
    a = ap.parse_args()
    out = open(a.out, "w") if a.out else None
    failed = 0
    for spec in a.specs:
        path, _, names = spec.partition(":")
        if sys.platform == "darwin" and not a.force and "GPU-UNSAFE-ON-METAL" in open(path).read():
            print(f"capped_diff: skipping {path}: GPU-UNSAFE-ON-METAL (pass --force)", file=sys.stderr)
            continue
        for m in names.split(",") if names else models_of(path):
            base = raw_command([a.spock, "check", path, "--model", m, "--json", "--no-cache"])
            t = time.perf_counter()
            try:
                cpu = subprocess.run(base, capture_output=True, text=True, timeout=a.cpu_timeout)
                cpu_rep, cpu_s = report(cpu.stdout), round(time.perf_counter() - t, 3)
            except subprocess.TimeoutExpired:
                cpu_rep, cpu_s = None, None
            label = f"capped_diff {os.path.basename(path)} {m}"
            cmd = slot.wrap(label, int(a.secs) + 15,
                            [sys.executable, RSSCAP, str(a.cap_mb), str(a.secs)] + base + ["--gpu"])
            g = subprocess.run(cmd, capture_output=True, text=True)
            rss = RSS_LINE.search(g.stderr)
            note = next((l for l in g.stderr.splitlines() if l.startswith("spock:")), "")
            gpu_rep = report(g.stdout)
            killed = rss.group(4) if rss else "unknown"
            same = cpu_rep is not None and cpu_rep == gpu_rep
            row = {"file": os.path.basename(path), "model": m,
                   "cpu": (cpu_rep or {}).get("outcome", {}).get("kind") if cpu_rep else "timeout",
                   "cpu_s": cpu_s, "gpu_s": float(rss.group(3)) if rss else None,
                   "gpu_peak_mb": int(rss.group(2)) if rss else None, "killed": killed,
                   "same": same, "note": note[:200]}
            failed += killed != "no" or not same
            line = json.dumps(row)
            print(line, flush=True)
            if out:
                out.write(line + "\n")
                out.flush()
    print(f"CAPPED_DIFF {failed} failed", file=sys.stderr)
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
