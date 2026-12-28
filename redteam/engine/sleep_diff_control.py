#!/usr/bin/env python3
"""Controls for sleep_diff.py: runs that all fail alike must fail it, and runs that all find the same
violation must not. Needs no spock: each stand-in is a script.

usage: sleep_diff_control.py"""
import json, os, subprocess, sys, tempfile

TOOL = os.path.join(os.path.dirname(os.path.abspath(__file__)), "sleep_diff.py")
REPORT = json.dumps({"model": "m", "outcome": {"kind": "deadlock"}, "distinct": 2, "generated": 2,
                     "depth": 2, "seconds": 0.1, "trace": []})
PROOF = json.dumps({"model": "m", "outcome": {"kind": "proved"}, "obligations": 1, "proved": 1,
                    "failed": 0, "unknown": 0})
NULL_OUTCOME = json.dumps({"model": "m", "outcome": None})
NO_KIND = json.dumps({**json.loads(REPORT), "outcome": {}})
NO_MODEL = json.dumps({**json.loads(REPORT), "model": None})
BAD_COUNT = json.dumps({**json.loads(REPORT), "distinct": "2"})
SPEC = "model m { }\n"

# Each stand-in's shell script, the exit code sleep_diff.py must give, and what it must say.
CONTROLS = {
    "fails": ("exit 1", 1, "1 failed to run"),
    "succeeds, silently": ("exit 0", 1, "1 failed to run"),
    "isn't json": ("echo oops", 1, "1 failed to run"),
    "is cut short": ("echo '{\"outcome\":'", 1, "1 failed to run"),
    "isn't a report": ("echo '{}'", 1, "1 failed to run"),
    "has a null outcome": (f"echo '{NULL_OUTCOME}'; exit 1", 1, "1 failed to run"),
    "has an outcome of no kind": (f"echo '{NO_KIND}'", 1, "1 failed to run"),
    "names no model": (f"echo '{NO_MODEL}'", 1, "1 failed to run"),
    "has a count that isn't a number": (f"echo '{BAD_COUNT}'", 1, "1 failed to run"),
    "fails with sleep sets alone": (
        f"[ -n \"$SPOCK_NO_SLEEP\" ] && echo '{REPORT}'", 1, "1 failed to run"),
    "finds a violation": (f"echo '{REPORT}'; exit 12", 0, "0 difference(s) in 1 models"),
    "proves it": (f"echo '{PROOF}'", 0, "0 difference(s) in 1 models"),
    "differs": (f"echo '{REPORT}' | sed \"s/: 2/: 2$SPOCK_NO_SLEEP/\"", 1, "1 difference(s)"),
}

def main():
    wrong = 0
    with tempfile.TemporaryDirectory() as tmp:
        spec, spock = os.path.join(tmp, "m.spock"), os.path.join(tmp, "spock")
        open(spec, "w").write(SPEC)
        for name, (script, code, says) in CONTROLS.items():
            with open(spock, "w") as f:
                f.write(f"#!/bin/sh\n{script}\n")
            os.chmod(spock, 0o755)
            p = subprocess.run([sys.executable, TOOL, "--spock", spock, "--out", tmp, spec],
                               capture_output=True, text=True)
            ok = p.returncode == code and says in p.stdout
            wrong += not ok
            print(f"{'ok' if ok else 'WRONG'}: a spock that {name}")
            if not ok:
                print(f"  exit {p.returncode}, not {code}: {p.stdout}{p.stderr}")
    print(f"{wrong} wrong of {len(CONTROLS)} controls")
    sys.exit(1 if wrong else 0)

if __name__ == "__main__":
    main()
