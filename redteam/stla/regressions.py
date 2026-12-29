"""Guard previously verified core verdicts against the original sTLA+ reports."""

import hashlib
import json
from pathlib import Path
from zipfile import ZipFile

from upstream import REVISION, SHA256

BASE = Path(__file__).parent
VERDICTS = {"clean-match", "witness-match", "early-witness"}


def inventory(ids):
    return hashlib.sha256(json.dumps(sorted(ids)).encode()).hexdigest()


def select(suite, cases, base=BASE):
    metadata = json.loads((base / "regressions.json").read_text())
    if metadata["revision"] != REVISION or metadata["snapshot_sha256"] != SHA256:
        raise ValueError("regression oracle belongs to another snapshot")
    index = {case["id"]: case for case in cases}
    entry = metadata[suite]
    if len(index) != len(cases) or inventory(index) != entry["inventory"]:
        raise ValueError("core fixture selection changed")
    if not entry["cases"]:
        raise ValueError("empty regression suite")
    selected = []
    with ZipFile(base / "oracles.zip") as archive:
        for ident, record in entry["cases"].items():
            case = index[ident]
            label = record["status"]
            if case["excluded"] or label not in VERDICTS:
                raise ValueError(f"invalid regression {ident}")
            key = hashlib.sha256(ident.encode()).hexdigest()[:20]
            log = archive.read(f"{suite}/{key}.log")
            if hashlib.sha256(log).hexdigest() != record["sha256"]:
                raise ValueError(f"wrong reference log for {ident}")
            selected.append(dict(case, reference=(record["exit"], log)))
    return selected, entry["cases"], metadata["stla"]


def verify(root, expected):
    rows = [json.loads(line) for line in (root / "results.jsonl").read_text().splitlines()]
    if not rows or sorted(row["id"] for row in rows) != sorted(expected):
        raise ValueError("incomplete regression run")
    errors = []
    for row in rows:
        ident = row["id"]
        want = expected[ident]["status"]
        if row["status"] != want:
            errors.append(f"{ident}: expected {want}, got {row['status']}")
    if errors:
        raise SystemExit("\n".join(errors))
