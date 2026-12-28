"""Conservative comparison of bounded sTLA+ runs. Different diagnostics are not equivalent."""

import argparse
import json
import re
from collections import Counter
from pathlib import Path

COUNTS = re.compile(
    r"([\d,]+) states generated, ([\d,]+) distinct states found, 0 states left on queue"
)
DEPTH = re.compile(r"The depth of the complete state graph search is (\d+)")
EXIT = {"ok": 0, "deadlock": 11, "invariant": 12, "property": 13, "step_property": 13}


def classify(row, folder):
    if row.get("excluded"):
        return "excluded"
    if row["stla"] in (124, 1) or row["stla"] < 0:
        return "reference-incomplete"
    if row["migrate"] != 0:
        if row["migrate"] != 1:
            return "migration-incomplete"
        if row["stla"] in (150, 151):
            return "both-rejected-review"
        return "migration-rejected"
    if "check" not in row or row["check"] == 124 or row["check"] < 0:
        return "check-incomplete"
    out = (folder / "check.log").read_text(errors="replace")
    try:
        reports = [
            json.loads(line) for line in out.splitlines() if line.startswith("{")
        ]
    except ValueError:
        return "invalid-report"
    reports = [r for r in reports if "outcome" in r]
    if len(reports) != 1 or reports[0].get("model") != "probe":
        return "invalid-report"
    report = reports[0]
    kind = report["outcome"]["kind"]
    row.update(
        kind=kind,
        target=report["outcome"].get("name"),
        distinct=report["distinct"],
        generated=report["generated"],
        depth=report["depth"],
    )
    if report.get("unchecked") != []:
        return "unchecked"
    if kind == "error":
        msg = report["outcome"].get("message", "")
        return (
            "check-incomplete" if "stopped after" in msg else "evaluation-error-review"
        )
    if EXIT.get(kind) != row["check"]:
        return "unexpected-status"
    if row["stla"] != 0:
        if kind == "ok":
            return "unexpected-success"
        if row["stla"] != EXIT[kind]:
            return "different-failure"
        # An exit code is not proof that the target and counterexample agree.
        return "same-failure-class-review" if report.get("trace") else "missing-witness"
    ref = (folder / "stla.log").read_text(errors="replace")
    if "Model checking completed. No error has been found." not in ref:
        return "reference-incomplete"
    if kind != "ok":
        return "unexpected-violation"
    counts, depth = COUNTS.findall(ref), DEPTH.findall(ref)
    if not counts or not depth:
        return "reference-incomplete"
    generated, distinct = [int(n.replace(",", "")) for n in counts[-1]]
    row.update(ref_generated=generated, ref_distinct=distinct, ref_depth=int(depth[-1]))
    if distinct != row["distinct"]:
        return "distinct-difference"
    if row["depth"] != row["ref_depth"]:
        return "depth-difference"
    if generated != row["generated"]:
        return "generated-difference"
    code = (folder / "probe.spock").read_text()
    migration = (folder / "migrate.log").read_text(errors="replace")
    if "TODO" in code or "diagnostics:" in migration or "Warning:" in ref:
        return "warnings-review"
    if not report.get("passed") or not distinct:
        return "incomplete"
    return "clean-match"


def summarize(root):
    rows = list(map(json.loads, (root / "runs.jsonl").read_text().splitlines()))
    planned = json.loads((root / "manifest.json").read_text())["ids"]
    if (
        not rows
        or sorted(r["id"] for r in rows) != sorted(planned)
        or len(set(planned)) != len(planned)
    ):
        raise ValueError("incomplete or duplicate results")
    totals = Counter()
    with (root / "results.jsonl").open("w") as output:
        for row in sorted(rows, key=lambda r: r["id"]):
            name = classify(row, root / row.get("logs", ""))
            totals[name] += 1
            print(json.dumps(dict(row, status=name)), file=output)
    (root / "summary.json").write_text(
        json.dumps(totals, sort_keys=True, indent=2) + "\n"
    )
    return totals


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("path", type=Path)
    options = parser.parse_args()
    counts = summarize(options.path)
    print(counts)
    raise SystemExit(0 if set(counts) == {"clean-match"} else 1)
