"""Compare full TLC DOT graphs with independent Spock exploration of migrated models."""

import argparse
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
import gzip
from hashlib import sha256
import json
from pathlib import Path
import shutil
import tempfile

from reference import REVISION, completed, digest, invoke


def index(directory):
    meta = json.loads((directory / "run.json").read_text())
    if meta["revision"] != REVISION:
        raise ValueError("wrong corpus revision")
    data = {}
    with (directory / "results.jsonl").open() as stream:
        for line in stream:
            row = json.loads(line)
            key = sha256(row["pair"].encode()).hexdigest()[:16]
            if key != row["id"] or key in data:
                raise ValueError(f"ambiguous input in {directory}")
            data[key] = row
    if len(data) != meta["pairs"]:
        raise ValueError(f"incomplete run in {directory}")
    return data


def verify(directory, row, files):
    hashes = row.get("artifacts", {})
    for name in files:
        path = directory / name
        if not path.is_file() or path.is_symlink() or hashes.get(name) != digest(path):
            raise ValueError(f"unbound or changed artifact {path}")


def verify_reference(directory, ref):
    verify(directory, ref, ("graph.dot.gz", "reference.log", "graph.cfg"))
    counts = completed((directory / "reference.log").read_text())
    if ref.get("rc") != 0 or counts != (ref["generated"], ref["distinct"]):
        raise ValueError(f"invalid reference completion in {directory}")


def compare(exe, model, ref, count, limit, seconds, spock_gib=4):
    if count == 0 or count > limit:
        return dict(status="reference-limit" if count else "empty-reference")
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp)
        for f in ("migration.log", "probe.spock"):
            shutil.copyfile(model / f, work / f)
        shutil.copyfile(ref / "graph.cfg", work / "graph.cfg")
        with gzip.open(ref / "graph.dot.gz", "rb") as source, (work / "graph.dot").open("wb") as dest:
            shutil.copyfileobj(source, dest)
        rc, _, log = invoke(exe, [str(count), str(limit)], work, seconds, spock=True, spock_gib=spock_gib)
        if rc:
            return dict(status="timeout" if rc == 124 else "comparison-error", rc=rc, reason=log[-240:])
        row = json.loads(log)
        if not row.get("status"):
            raise ValueError("missing graph verdict")
        return row


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--run", required=True, type=Path)
    parser.add_argument("--checker", required=True, type=Path)
    parser.add_argument("--reference", required=True, action="append", type=Path)
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--max-states", type=int, default=300000)
    parser.add_argument("--spock-gib", type=int, default=4, help="address-space limit per checker process")
    parser.add_argument("--jobs", type=int, default=4)
    parser.add_argument("--seconds", type=int, default=30)
    args = parser.parse_args()
    exe = args.checker.resolve(strict=True)
    models = index(args.run)
    refs = {}
    for directory in args.reference:
        for key, row in index(directory).items():
            if key not in refs or row["status"] == "exported":
                refs[key] = directory / key, row

    def run(key):
        model = models[key]
        report = dict(pair=model["pair"], id=key, verdict_status=model["status"])
        if model["migrate"]:
            return dict(report, status="import")
        if key not in refs:
            return dict(report, status="no-reference")
        path, ref = refs[key]
        if ref["pair"] != model["pair"]:
            raise ValueError("mismatched inputs")
        if ref["status"] != "exported":
            return dict(report, status="reference-" + ref["status"])
        verify(args.run / key, model, ("migration.log", "probe.spock"))
        verify_reference(path, ref)
        report.update(model_artifacts=model["artifacts"], reference_artifacts=ref["artifacts"])
        diff = compare(exe, args.run / key, path, ref["distinct"], args.max_states, args.seconds, args.spock_gib)
        return dict(report, **diff)

    positive = [k for k, v in models.items() if v["expected"] != "Error"]
    if not positive or not 0 < args.max_states <= 1000000 or min(args.jobs, args.seconds, args.spock_gib) < 1:
        parser.error("invalid selection or limits")
    args.output.mkdir(parents=True)
    meta = dict(revision=REVISION, checker_sha256=sha256(exe.read_bytes()).hexdigest(), pairs=len(positive),
                max_states=args.max_states, seconds=args.seconds, spock_gib=args.spock_gib)
    (args.output / "run.json").write_text(json.dumps(meta, indent=2) + "\n")
    counts = Counter()
    with (args.output / "results.jsonl").open("w") as stream, ThreadPoolExecutor(args.jobs) as pool:
        for row in pool.map(run, positive):
            counts[row["status"]] += 1
            print(json.dumps(row), file=stream, flush=True)
    print(json.dumps(counts))
    return int(counts["labelled-isomorphism"] != len(positive))


if __name__ == "__main__":
    raise SystemExit(main())
