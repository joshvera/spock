"""Flag lost imports and weaker evidence between two voiys runner directories."""

import argparse
import json
from pathlib import Path

from corpus import REVISION
from grade import MATCHES

EXACT = {"clean-counts", "failure-counts"}
REFERENCE = ("id", "expected", "expected_target", "ref_distinct", "ref_generated", "ref_depth")


def read_run(path):
    meta = json.loads((path / "run.json").read_text())
    if meta["revision"] != REVISION:
        raise ValueError(f"{path} uses a different corpus revision")
    rows = {}
    with (path / "results.jsonl").open() as stream:
        for line in stream:
            row = json.loads(line)
            name = row["pair"]
            if name in rows:
                raise ValueError(f"duplicate result for {name}")
            rows[name] = row
    if not rows or len(rows) != meta["pairs"]:
        raise ValueError(f"{path} has an empty or unfinished run")
    return rows


def compare(before, after):
    if before.keys() != after.keys():
        raise ValueError("the runs cover different configurations")
    lost = []
    gained = 0
    for name, old in before.items():
        new = after[name]
        if any(old[k] != new[k] for k in REFERENCE):
            raise ValueError(f"reference changed for {name}")
        a, b = old["status"], new["status"]
        positive = old["expected"] != "Error"
        if positive and old["migrate"] and new["migrate"] == 0:
            gained += 1
        if (positive and old["migrate"] == 0 and new["migrate"] != 0
                or a in EXACT and b != a
                or a in MATCHES and b not in MATCHES
                or b == "unexpected-accept"
                or b in {"incomplete", "different-verdict"} and a != b
                or b == "diagnostics" and old["migrate"] == 0 and a != b):
            lost.append((name, a, b))
    return gained, lost


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("before", type=Path)
    parser.add_argument("after", type=Path)
    args = parser.parse_args()
    try:
        gained, lost = compare(read_run(args.before), read_run(args.after))
    except (OSError, ValueError, KeyError, TypeError) as error:
        parser.error(str(error))
    for name, old, new in lost:
        print(f"{name}\t{old}\t{new}")
    print(f"{gained} new imports, {len(lost)} regressions")
    return int(bool(lost))


if __name__ == "__main__":
    raise SystemExit(main())
