#!/usr/bin/env python3
"""FuzzTLA's generic checker for Spock: TLC's command line in, TLC's exit statuses out.

    spock_tlc.py FuzzInput.json FuzzInput.cfg

FuzzTLA (tlaplus/model-checker-hardening, ADR 0033) runs this once per generated module,
with `compatibility = "tlc"` (spock.toml). It translates the module's typed JSON IR to
Spock (tla2spock.py), checks it with `spock check --json --workers 1`, and answers as TLC:

| Spock                                   | here | TLC meaning                  |
|-----------------------------------------|------|------------------------------|
| 0 ok                                    | 0    | pass, with TLC's statistics  |
| 10, 11, 12, 13                          | same | assumption, deadlock, invariant, property |
| 150, cause `undefined` (a value error)  | 75   | evaluation failure           |
| anything else, or no translation        | 1    | a crash, for triage          |

The statistics line, `N states generated, M distinct states found, 0 states left on
queue.`, lets FuzzTLA compare Spock's distinct-state count with TLC's.

Environment:
- SPOCK: the spock binary; default `spock` beside this file, then on PATH.
- SPOCK_FUZZ_MEM_MB: address-space limit of spock in MB (default 4096, 0 for none); FuzzTLA's
  own limit needs a systemd user manager, which CI runners and macOS lack.
- SPOCK_FUZZ_KEEP: a directory to copy each translation into, named by its hash.
"""
import hashlib
import json
import os
import shutil
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)

import tla2spock  # noqa: E402


def spock_binary():
    env = os.environ.get("SPOCK")
    if env:
        return env
    beside = os.path.join(HERE, "spock")
    if os.access(beside, os.X_OK):
        return beside
    found = shutil.which("spock")
    if found:
        return found
    sys.exit("spock_tlc: no spock binary (set SPOCK)")


def limit_memory():
    mb = int(os.environ.get("SPOCK_FUZZ_MEM_MB", "4096"))
    if mb > 0:
        import resource
        try:
            resource.setrlimit(resource.RLIMIT_AS, (mb << 20, mb << 20))
        except (ValueError, OSError):
            pass  # macOS ignores or refuses RLIMIT_AS


def check(out, text):
    """spock check of `text`, written to `out`: its JSON report and exit status."""
    with open(out, "w") as f:
        f.write(text)
    keep = os.environ.get("SPOCK_FUZZ_KEEP")
    if keep:
        os.makedirs(keep, exist_ok=True)
        h = hashlib.sha256(text.encode()).hexdigest()[:16]
        shutil.copy(out, os.path.join(keep, h + ".spock"))
    proc = subprocess.run([spock_binary(), "check", out, "--json", "--workers", "1", "--ignore-expect"],
                          capture_output=True, text=True, preexec_fn=limit_memory)
    try:
        return json.loads(proc.stdout), proc.returncode
    except json.JSONDecodeError:
        print(f"spock exited with status {proc.returncode} without a report")
        print(proc.stderr[-4000:])
        sys.exit(1)


def main():
    if len(sys.argv) != 3:
        sys.exit("usage: spock_tlc.py FuzzInput.json FuzzInput.cfg")
    ir_path, cfg_path = sys.argv[1], sys.argv[2]
    with open(ir_path) as f:
        ir = json.load(f)
    with open(cfg_path) as f:
        cfg = f.read()
    info = {}
    try:
        text = tla2spock.translate(ir, cfg, info)
    except tla2spock.Unsupported as e:
        print(f"Spock translation: unsupported: {e}")
        sys.exit(1)
    except RecursionError:
        print("Spock translation: unsupported: nesting too deep")
        sys.exit(1)

    if info["big_literal"]:
        # TLC: EC.TLC_INTEGER_TOO_BIG, wherever the literal stands.
        print("TLC can't handle a number this big (an integer literal outside 32 bits)")
        sys.exit(75)

    out = os.path.join(os.path.dirname(os.path.abspath(ir_path)), "FuzzInput.spock")
    report, code = check(out, text)
    outcome = report.get("outcome", {})
    if code == 150 and outcome.get("cause") == "undefined" and \
            any(f"evaluating {n}:" in outcome.get("message", "") for n in info["constant_invariants"]):
        # TLC ignores an error in its first evaluation of a constant-level invariant.
        text = tla2spock.translate(ir, cfg, assume_constants=False)
        report, code = check(out, text)
    outcome = report.get("outcome", {})
    kind = outcome.get("kind")
    message = outcome.get("message", "")
    if code == 0 and kind == "ok":
        print("Model checking completed. No error has been found.")
        print(f"{report.get('generated', 0)} states generated, {report.get('distinct', 0)} distinct states "
              f"found, 0 states left on queue.")
        sys.exit(0)
    if code == 10 and info["constant_invariants"]:
        # TLC fails on a constant-level invariant that is FALSE ("The invariant of Inv is
        # equal to FALSE") before any state.
        print("Spock: a constant-level invariant is FALSE (TLC: the invariant is equal to FALSE)")
        sys.exit(75)
    if code in (10, 11, 12, 13):
        print(f"Spock: {kind} {outcome.get('name', '')} violated ({report.get('distinct', 0)} distinct states)")
        sys.exit(code)
    if code == 150 and outcome.get("cause") == "undefined":
        print(f"Spock evaluation error: {message}")
        sys.exit(75)
    print(f"Spock exited with status {code}: {kind} {outcome.get('cause', '')}: {message}")
    sys.exit(1)


if __name__ == "__main__":
    main()
