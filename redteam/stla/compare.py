"""Conservative comparison of bounded sTLA+ runs. Different diagnostics are not equivalent."""

import argparse
import json
from collections import Counter
from pathlib import Path

if __package__:
    from .industry.compare import classify as compare_reports
else:
    from industry.compare import classify as compare_reports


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
    def read(name):
        return (folder / name).read_text(errors="replace")

    # Older result directories have no input copies. They can still
    # establish graph counts, but never confirm an unbound witness.
    inputs = {}
    for label, filename in [("source", "input.tla"), ("config", "input.cfg")]:
        if (folder / filename).is_file():
            inputs[label] = read(filename)
    result = compare_reports(
        row["stla"], read("stla.log"), row["check"], read("check.log"),
        migration=read("migrate.log"), code=read("probe.spock"), **inputs,
    )
    status = result.pop("status")
    row.update(result)
    return status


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
    raise SystemExit(0 if set(counts) <= {"clean-match", "witness-match"} else 1)
