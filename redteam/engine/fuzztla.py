#!/usr/bin/env python3
"""Compare migrated FuzzTLA regression cases with their recorded TLC verdicts on Linux.

This screens pass/violation and violation class. It does not establish translation
equivalence, shortest witness parity or agreement on models rejected by TLC.
"""
import argparse
from collections import Counter
import json
import os
from pathlib import Path
import re
import resource
import signal
import subprocess
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from common import add_common_args, out_dir

EXITS = {"ok": 0, "invariant": 12, "step_property": 13, "property": 13}


class Unscored(Exception):
    """A missing precondition for comparing the two verdicts."""


def limits():
    for kind, cap in [(resource.RLIMIT_AS, 768 << 20), (resource.RLIMIT_CPU, 3),
                      (resource.RLIMIT_CORE, 0), (resource.RLIMIT_FSIZE, 16 << 20)]:
        resource.setrlimit(kind, (cap, cap))


def invoke(cmd, cwd):
    # Bound the child's output too. Large traces can otherwise exhaust the driver.
    with tempfile.TemporaryFile() as out, tempfile.TemporaryFile() as err:
        with subprocess.Popen(cmd, stdout=out, stderr=err, cwd=cwd,
                              start_new_session=True, preexec_fn=limits) as proc:
            try:
                code = proc.wait(timeout=8)
            except subprocess.TimeoutExpired:
                os.killpg(proc.pid, signal.SIGKILL)
                raise Unscored("timeout", cmd[1])
        if code < 0:
            raise Unscored("signal", f"{cmd[1]} signal {-code}")
        out.seek(0)
        try:
            report = json.load(out)
            if isinstance(report, dict):
                return code, report
        except (ValueError, UnicodeError):
            pass
        err.seek(0)
        raise Unscored("invalid-report", (cmd[1], code, err.read(256).decode(errors="replace")))


def field(pattern, text):
    # Only the pinned corpus's single-line scalar and inline exit formats.
    values = re.findall(pattern, text, re.M)
    if len(values) != 1:
        raise Unscored("unsupported-format", pattern)
    return values[0]


def obligations(cfg, model):
    # Deliberately narrow. Require each named obligation, including its role.
    wanted = Counter()
    for line in cfg.splitlines():
        if not line.strip():
            continue
        key, _, value = line.strip().partition(" ")
        if key in ("SPECIFICATION", "INIT", "NEXT", "CONSTANT", "CHECK_DEADLOCK"):
            continue
        if key not in ("INVARIANT", "PROPERTY") or not re.fullmatch(r"\w+", value):
            raise Unscored("unsupported-config", line)
        wanted[key, "State::" + value.lower()] += 1
    if not wanted:
        raise Unscored("no-obligation")
    found = Counter()
    temporal = set()
    for key, names in re.findall(r"^\s*(invariants|properties|step_properties) = \[([^\]]*)\];", model, re.M):
        for name in names.split(","):
            if name.strip():
                found["INVARIANT" if key == "invariants" else "PROPERTY", name.strip()] += 1
                if key == "properties":
                    temporal.add(name.strip())
    if found != wanted:
        raise Unscored("obligation-mismatch", f"{wanted} vs {found}")
    return set(wanted), temporal


def witness(required, temporal, outcome, trace, row):
    name = outcome.get("name")
    if not trace or not isinstance(name, str):
        raise Unscored("missing-witness", name)
    role = "INVARIANT" if outcome["kind"] == "invariant" else "PROPERTY"
    if (role, name) in required:
        return
    # spock_engine::properties checks always(state predicate) as an
    # invariant named after the configured property. The original roles
    # must already match the emitted declarations exactly. A step-only
    # declaration cannot account for an invariant counterexample.
    if role == "INVARIANT" and name in temporal and ("PROPERTY", name) in required:
        row["lowered_property"] = name
        return
    raise Unscored("missing-witness", name)


def screen(args, case, work, row):
    metadata = case.read_text()
    tlc = int(field(r"^exit: \{tlc: (\d+),.*\}$", metadata))
    row["tlc"] = tlc
    source = case.parent / (field(r"^module: (\w+)$", metadata) + ".tla")
    config = case.parent / field(r"^config: (\w+\.cfg)$", metadata)
    if not source.is_file() or not config.is_file():
        raise Unscored("missing-input")
    cmd = [args.spock, "migrate", "--json", source, config]
    rc, migration = invoke(cmd + (["--no-opt"] if args.no_opt else []), work)
    if migration.get("typecheck_errors"):
        raise Unscored("type-error", migration["typecheck_errors"][0])
    code = migration.get("code")
    if rc or migration.get("typecheck_errors") != [] or not isinstance(code, str):
        raise Unscored("migration-rejected", rc)
    if migration.get("diagnostics") != [] or "TODO" in code:
        raise Unscored("migration-warning", migration.get("diagnostics") or "TODO")
    # FuzzTLA invokes TLC with -deadlock. Match that setting on the only model.
    model, body = field(r"^model (\w+) \{\n([\s\S]*?)^\}$", code)
    required, temporal = obligations(config.read_text(), body)
    if "deadlock" not in body:
        code = code.replace(f"model {model} {{\n", f"model {model} {{\n    deadlock = false;\n")
    elif "deadlock = false;" not in body:
        raise Unscored("deadlock-setting")
    spec = work / "case.spock"
    spec.write_text(code)
    rc, report = invoke([args.spock, "check", "--json", "--ignore-expect", "--no-cache",
                         "--no-config", "--exact", "--workers", "1", "--max-distinct",
                         "10000", spec], work)
    outcome = report.get("outcome")
    if not isinstance(outcome, dict) or report.get("model") != model:
        raise Unscored("invalid-report", rc)
    kind = row["kind"] = outcome.get("kind")
    if kind == "error":
        message = outcome.get("message", "")
        raise Unscored("state-limit" if "limit 10000)" in message else "check-error", message)
    if EXITS.get(kind) != rc or report.get("unchecked") != [] or not report.get("distinct"):
        raise Unscored("incomplete-report", rc)
    if rc:
        witness(required, temporal, outcome, report.get("trace"), row)
    if tlc not in EXITS.values():
        raise Unscored("no-reference-verdict")
    if (tlc == 0) != (rc == 0):
        return "disagreement"
    return "same" if rc == tlc else "different-violation-class"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    add_common_args(parser, "fuzztla")
    parser.add_argument("--suite", type=Path, required=True, help="FuzzTLA regression-tests directory")
    parser.add_argument("--vm", action="store_true", help="use the VM instead of native execution")
    parser.add_argument("--no-opt", action="store_true", help="disable migration optimizations")
    args = parser.parse_args()
    root = args.suite.resolve()
    cases = sorted(root.rglob("test.yaml"))
    if not cases or sys.platform != "linux":
        parser.error("requires Linux and a nonempty FuzzTLA regression-tests directory")
    output = Path(out_dir("fuzztla", args.out))
    counts = Counter()
    with tempfile.TemporaryDirectory() as tmp, (output / "results.jsonl").open("w") as log:
        os.environ["SPOCK_CACHE_DIR"] = tmp
        os.environ["SPOCK_VM"] = "1" if args.vm else ""
        for case in cases:
            row = {"case": str(case.parent.relative_to(root))}
            try:
                status = screen(args, case, Path(tmp), row)
            except Unscored as exc:
                status = exc.args[0]
                if len(exc.args) > 1:
                    row["detail"] = str(exc.args[1])[:360]
            row["status"] = status
            counts[status] += 1
            print(json.dumps(row, sort_keys=True), file=log, flush=True)
            if status in ("disagreement", "different-violation-class"):
                spec = output / (case.parent.name + ".spock")
                spec.write_text((Path(tmp) / "case.spock").read_text())
                print(f"{spec} {status} TLC={row['tlc']} Spock={row['kind']}")
    print(f"FuzzTLA {len(cases)} cases {dict(sorted(counts.items()))}")
    if counts["disagreement"] or not (counts["same"] + counts["different-violation-class"]):
        sys.exit(1)


if __name__ == "__main__":
    main()
