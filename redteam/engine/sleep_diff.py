#!/usr/bin/env python3
"""Sleep sets (RFD0027): spock check --json must be identical (timings aside) with them and with
SPOCK_NO_SLEEP=1, on machine code and on the VM's loop, for each number of workers, including the
first problem found and its trace.

A state limit turns sleep sets off, so none is given: a model whose plain check outlasts
--timeout is skipped, and named at the end. A run that gives no report fails, even if every run
does. A model that uses them says how many successors they skipped, unless its check stops at a
problem.

usage: sleep_diff.py [--workers 1,4] [--jobs 2] [--spock BIN] [--out DIR] SPEC_OR_DIR.."""
import argparse, concurrent.futures as cf, json, os, re, subprocess, sys
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))
from common import add_common_args, isolate_cache, out_dir
from differential import models_of, specs_in
from workers_diff import strip

BACKENDS = {"machine_code": {}, "vm": {"SPOCK_VM": "1"}}
# The counts in a report by search, and in one by proof, which has no counts of states.
SEARCH = ("distinct", "generated", "depth")
PROOF = ("obligations", "proved", "failed", "unknown")
SKIPPED = re.compile(r"sleep sets: skipped (\d+) of (\d+)")

class NoReport(Exception):
    """A run that gave no report, so there is nothing to compare: the tool's failure, however many
    runs fail alike."""

def is_report(report):
    """Whether it has a model, a verdict and its counts, as spock_oracle's answer.rs reads them."""
    if not isinstance(report, dict) or not isinstance(report.get("model"), str):
        return False
    outcome = report.get("outcome")
    kind = outcome.get("kind") if isinstance(outcome, dict) else None
    if not isinstance(kind, str) or not kind:
        return False
    counts = [report.get(c) for c in (PROOF if "obligations" in report else SEARCH)]
    # A bool is an int to Python, but not a count.
    return all(type(n) is int and n >= 0 for n in counts)

def check(spock, spec, model, workers, extra, timeout, after):
    """The stripped report, or None if it takes too long, and stderr. A violation or an error in the
    model is a report. Raises NoReport if there is none."""
    env = {k: v for k, v in os.environ.items() if k not in ("SPOCK_VM", "SPOCK_NO_SLEEP")}
    env.update(extra, SPOCK_SLEEP_STATS="1", SPOCK_SLEEP_AFTER=after)
    cmd = [spock, "check", spec, "--model", model, "--exact", "--json", "--no-cache",
           "--workers", workers]
    try:
        p = subprocess.run(cmd, capture_output=True, text=True, timeout=timeout, env=env)
    except subprocess.TimeoutExpired:
        return None, ""
    except OSError as e:
        raise NoReport(str(e)) from e
    try:
        report = json.loads(p.stdout)
    except json.JSONDecodeError:
        report = None
    if not is_report(report):
        raise NoReport(f"exit {p.returncode}: {(p.stderr or p.stdout)[-200:].strip()}")
    return json.dumps(strip(report), sort_keys=True), p.stderr

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("paths", nargs="+")
    ap.add_argument("--workers", default="1,4")
    ap.add_argument("--jobs", type=int, default=2)
    ap.add_argument("--after", default="0", help="successors to generate before using them")
    ap.add_argument("--timeout", type=int, default=20)
    add_common_args(ap, "sleep_diff")
    a = ap.parse_args()
    isolate_cache()
    out = out_dir("sleep_diff", a.out)
    jobs = [(s, m) for s in specs_in(a.paths) for m in models_of(s)]

    def one(job):
        try:
            return *job, *compare(*job)
        except NoReport as e:
            return *job, e, None

    def compare(spec, model):
        plain, _ = check(a.spock, spec, model, "1", {"SPOCK_NO_SLEEP": "1"}, a.timeout, "0")
        if plain is None:
            return None, None
        res, skipped = {"plain": plain}, None
        for backend, extra in BACKENDS.items():
            for workers in a.workers.split(","):
                # The VM is slower, and so is a loaded machine.
                got, err = check(a.spock, spec, model, workers, extra, 20 * a.timeout, a.after)
                res[f"{backend}.{workers}w"] = got or "timed out"
                if m := SKIPPED.search(err):
                    skipped = m.groups()
        return res, skipped

    diffs, slept, late, failed = 0, 0, [], 0
    with cf.ThreadPoolExecutor(a.jobs) as pool:
        for spec, model, res, skipped in pool.map(one, jobs):
            name = f"{spec} --model {model}"
            if res is None:
                late.append(name)
                continue
            if isinstance(res, NoReport):
                failed += 1
                print(f"FAILED {name}: a run gave no report ({res})", flush=True)
                continue
            slept += skipped is not None
            note = f" (skipped {skipped[0]} of {skipped[1]})" if skipped else ""
            if len(set(res.values())) > 1:
                diffs += 1
                base = f"{out}/{os.path.basename(spec)[:-6]}_{model}"
                for run, txt in res.items():
                    open(f"{base}.{run}.json", "w").write(txt + "\n")
                print(f"DIFF {name}{note}; outputs in {base}.*.json", flush=True)
            else:
                print(f"same {name}{note}", flush=True)
    for name in late:
        print(f"skipped {name}: its plain check takes over {a.timeout} s")
    print(f"{diffs} difference(s) in {len(jobs) - len(late) - failed} models; "
          f"{slept} said what sleep sets skipped; {len(late)} not checked; {failed} failed to run")
    sys.exit(1 if diffs or failed else 0)

if __name__ == "__main__":
    main()
