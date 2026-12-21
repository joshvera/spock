#!/usr/bin/env python3
"""cli_speed.py SPOCK SPECS OUT [--rounds 3] [--workers 12] [--timeout 60] [--models F:M,...]

What `spock check --gpu` costs or saves end to end, model by model: wall clock of
`spock check --no-cache --json --workers N` against the same with `--gpu`, warm (one untimed
--gpu run first fills the shader or PTX cache), rounds alternated, every --gpu run inside the GPU
slot (slot.py). Models the GPU doesn't take (the stderr note says ineligible or unavailable) are
listed but not timed. The JSON must agree but for `seconds`, else the row says DIFF.

Writes OUT/results.jsonl (raw runs, with the load average) and prints a table sorted by the
ratio gpu/cpu, so the models where --gpu loses come first, with the GPU note (JIT and BFS).
On macOS a spec holding the marker GPU-UNSAFE-ON-METAL (P1-W) is skipped unless --force.
"""
import argparse, json, os, re, statistics, subprocess, sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import slot
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))
from common import raw_command, without_assessment

# Times the command itself, the same way on both sides: the shim takes the clock after its own
# start-up, so neither the slot's wait nor its wrapper's (python) start-ups are counted.
SHIM = ("import subprocess, sys, time\n"
        "t = time.perf_counter()\n"
        "p = subprocess.run(sys.argv[1:])\n"
        "sys.stderr.write('cli_speed: cmd_ms=%.1f\\n' % ((time.perf_counter() - t) * 1000))\n"
        "sys.exit(p.returncode)\n")

def run(cmd, cwd, timeout, gpu):
    # Probe raw-mode support before the timing shim and the GPU resource wrapper.
    cmd = [sys.executable, "-c", SHIM] + raw_command(list(cmd))
    if gpu:
        cmd = slot.wrap("cli_speed", timeout, cmd)
    try:
        p = subprocess.run(cmd, cwd=cwd, capture_output=True, text=True, timeout=timeout + 600)
    except subprocess.TimeoutExpired:
        return None, "timeout", ""
    note = next((l for l in p.stderr.splitlines() if l.startswith("spock:")), "")
    m = re.search(r"cli_speed: cmd_ms=([0-9.]+)", p.stderr)
    wall = float(m.group(1)) / 1000.0 if m else None
    try:
        d = without_assessment(json.loads(p.stdout))
        d.pop("seconds", None)
        return wall, json.dumps(d, sort_keys=True), note
    except ValueError:
        return None, f"rc={p.returncode}", note

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("spock"); ap.add_argument("specs"); ap.add_argument("out")
    ap.add_argument("--rounds", type=int, default=3)
    ap.add_argument("--workers", type=int, default=12)
    ap.add_argument("--timeout", type=int, default=60)
    ap.add_argument("--models", default=None, help="comma-separated FILE:MODEL list")
    ap.add_argument("--force", action="store_true", help="run GPU-UNSAFE-ON-METAL specs on macOS too")
    a = ap.parse_args()
    os.makedirs(a.out, exist_ok=True)
    if a.models:
        todo = [tuple(x.rsplit(":", 1)) for x in a.models.split(",")]
    else:
        todo = [(f, m) for f in sorted(x for x in os.listdir(a.specs) if x.endswith(".spock"))
                for m in re.findall(r"^model\s+(\w+)\s*\{", open(os.path.join(a.specs, f)).read(), re.M)]
    if sys.platform == "darwin" and not a.force:
        unsafe = {f for f, _ in todo if "GPU-UNSAFE-ON-METAL" in open(os.path.join(a.specs, f)).read()}
        for f in sorted(unsafe):
            print(f"cli_speed: skipping {f}: GPU-UNSAFE-ON-METAL (pass --force)", file=sys.stderr)
        todo = [(f, m) for f, m in todo if f not in unsafe]
    spock = os.path.abspath(a.spock)
    rows = []
    with open(os.path.join(a.out, "results.jsonl"), "w") as fo:
        for f, m in todo:
            base = [spock, "check", f, "--model", m, "--no-cache", "--json", "--workers", str(a.workers)]
            _, _, note = run(base + ["--gpu"], a.specs, a.timeout, True)  # warm-up, and the note
            if "checked on" not in note:
                fo.write(json.dumps({"file": f, "model": m, "note": note}) + "\n"); fo.flush()
                continue
            cpu, gpu, outs = [], [], set()
            for r in range(a.rounds):
                for g in ([False, True] if r % 2 == 0 else [True, False]):
                    w, out, n = run(base + (["--gpu"] if g else []), a.specs, a.timeout, g)
                    outs.add(out)
                    (gpu if g else cpu).append(w)
                    if g:
                        note = n or note
                    fo.write(json.dumps({"file": f, "model": m, "gpu": g, "round": r, "wall_s": w,
                                         "load": round(os.getloadavg()[0], 1), "note": n}) + "\n")
                    fo.flush()
            ok = [x for x in cpu if x is not None], [x for x in gpu if x is not None]
            if ok[0] and ok[1]:
                c, g = statistics.median(ok[0]), statistics.median(ok[1])
                rows.append((g / c, f, m, c, g, len(outs) > 1, note))
    print(f"{'model':40s} {'cpu s':>8s} {'gpu s':>8s} {'gpu/cpu':>8s}  note")
    for ratio, f, m, c, g, diff, note in sorted(rows, reverse=True):
        tail = re.sub(r"^spock: checked on ", "", note)
        print(f"{f[:-6] + ':' + m:40.40s} {c:8.3f} {g:8.3f} {ratio:8.2f}  {'DIFF ' if diff else ''}{tail}")
    print(f"{sum(1 for r in rows if r[0] > 1)} of {len(rows)} GPU models are slower with --gpu")

if __name__ == "__main__":
    main()
