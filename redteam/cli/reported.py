#!/usr/bin/env python3
"""Replay Josh Vera's reports #81–89 against a release CLI, independent of Rust unit tests.

Exercise both backends, with and without automatic reductions. For migrations,
exercise both optimizer settings and require the named property on failures.
"""
import argparse
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from common import add_common_args

INPUTS = Path(__file__).with_name("reports").resolve()
CASES = {
    "81": (150, "error", "integer overflow"),
    "82": (150, "error", "integer overflow"),
    "83": (150, "error", "integer overflow"),
    "84": (12, "invariant", "State::holds"),
    "85": (13, "property", "State::finishes"),
    "86": (150, "error", "no outer here"),
    "86b": (0, "ok", ""),
}
MIGRATIONS = {
    "Fork": (0, "ok", ""),
    "Inductive": (12, "invariant", "State::inv"),
    "Gap": (12, "invariant", "State::type_ok"),
}


def check(binary, path, expected):
    code, kind, detail = expected
    for vm in ("0", "1"):
        for exact in (False, True):
            cmd = [binary, "check", path, "--ignore-expect", "--json", "--no-cache",
                   "--no-config", "--workers", "1"]
            if exact:
                cmd.append("--exact")
            result = subprocess.run(cmd, capture_output=True, env=dict(os.environ, SPOCK_VM=vm),
                                    timeout=30)
            report = json.loads(result.stdout)
            outcome = report["outcome"]
            if kind == "error":
                evidence = detail in outcome.get("message", "")
            elif kind == "ok":
                evidence = report["distinct"] > 0 and report["unchecked"] == []
            else:
                evidence = outcome.get("name") == detail and bool(report.get("trace"))
            if result.returncode != code or outcome["kind"] != kind or not evidence:
                raise RuntimeError(f"{path} vm={vm} exact={exact} expected {expected}, got {report}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    add_common_args(parser, "reported")
    binary = parser.parse_args().spock
    for case, expected in CASES.items():
        check(binary, INPUTS / f"issue_{case}.spock", expected)
    with tempfile.TemporaryDirectory() as work:
        for name, expected in MIGRATIONS.items():
            for optimize in (False, True):
                cmd = [binary, "migrate", "--json", INPUTS / f"{name}.tla", INPUTS / f"{name}.cfg"]
                if not optimize:
                    cmd.append("--no-opt")
                migration = json.loads(subprocess.check_output(cmd, cwd=work, timeout=30))
                if migration["typecheck_errors"] or "TODO" in migration["code"]:
                    raise RuntimeError(f"{name}: incomplete migration")
                path = Path(work) / f"{name}.spock"
                path.write_text(migration["code"])
                check(binary, path, expected)
    print("Reports #81–89 passed on native and VM, with and without reductions.")


if __name__ == "__main__":
    main()
