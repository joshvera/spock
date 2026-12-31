"""Capture checked reports from two complete, fresh runs of the bundled inputs."""

import argparse
import hashlib
import json
from pathlib import Path
from zipfile import ZipFile, ZipInfo, ZIP_DEFLATED

from compare import summarize
from regressions import BASE, VERDICTS, inventory
from upstream import REVISION, SHA256


def capture(root, dest):
    meta = dict(revision=REVISION, snapshot_sha256=SHA256)
    previous = json.loads((BASE / "regressions.json").read_text())
    logs = {}
    for suite in ("files", "cases"):
        folder = root / suite
        manifest = json.loads((folder / "manifest.json").read_text())
        if (manifest.get("regressions") or manifest["suite"] != suite
                or manifest["upstream_revision"] != REVISION
                or manifest.get("snapshot_sha256") != SHA256
                or manifest["stla"] != meta.setdefault("stla", manifest["stla"])):
            raise ValueError("expected two live suites at the pinned revision with one reference")
        summarize(folder)
        records = {}
        for row in map(json.loads, (folder / "results.jsonl").read_text().splitlines()):
            if row["status"] not in VERDICTS:
                continue
            ident = row["id"]
            key = hashlib.sha256(ident.encode()).hexdigest()[:20]
            if row["logs"] != key:
                raise ValueError(f"wrong log for {ident}")
            log = (folder / key / "stla.log").read_bytes()
            records[ident] = dict(
                status=row["status"], exit=row["stla"], sha256=hashlib.sha256(log).hexdigest()
            )
            logs[f"{suite}/{key}.log"] = log
        if not records:
            raise ValueError("empty regression list")
        prior = previous[suite]
        if inventory(manifest["ids"]) != prior["inventory"]:
            raise ValueError("incomplete or changed fixture inventory")
        for ident, record in prior["cases"].items():
            if records.get(ident, {}).get("status") != record["status"]:
                raise ValueError(f"lost or changed verdict for {ident}")
        meta[suite] = dict(inventory=inventory(manifest["ids"]), cases=records)
    dest.mkdir(parents=True, exist_ok=False)
    with ZipFile(dest / "oracles.zip", "w") as archive:
        for key, log in sorted(logs.items()):
            archive.writestr(ZipInfo(key), log, compress_type=ZIP_DEFLATED, compresslevel=9)
    (dest / "regressions.json").write_text(json.dumps(meta, indent=2) + "\n")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("runs", type=Path, help="parent of files/ and cases/")
    parser.add_argument("output", type=Path, help="new directory for review before installation")
    args = parser.parse_args()
    capture(args.runs, args.output)
