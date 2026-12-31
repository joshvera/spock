"""Migrate and check every selected pair before consulting the pinned TLC result."""

import argparse
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from hashlib import sha256
import json
from pathlib import Path
import sys

from corpus import REVISION, SPLITS, load
from grade import MATCHES, classify

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "stla" / "industry"))
from runner import execute


def run_case(name, case, root, exe, directory, timeout):
    # These flat directories make it safe to export even a deeply nested corpus.
    key = sha256(name.encode()).hexdigest()[:16]
    dest = directory / key
    dest.mkdir()
    rc, _, migration, program = execute(case, root.parent, exe, "migrate", timeout)
    (dest / "migration.log").write_text(migration)
    if program:
        (dest / "probe.spock").write_text(program)
    check, output = None, ""
    if rc == 0 and program:
        check, _, output, _ = execute(case, root.parent, exe, "check", timeout, program)
        (dest / "check.log").write_text(output)
    return key, rc, migration, program, check, output


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--corpus", type=Path, required=True)
    parser.add_argument("--spock", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True, help="new result directory")
    parser.add_argument("--suite", choices=SPLITS, action="append", help="repeat to combine suites")
    parser.add_argument("--seconds", type=int, default=90, help="per process")
    parser.add_argument("--jobs", type=int, default=2)
    parser.add_argument("--pair", action="append", help="repeat to select manifest IDs")
    args = parser.parse_args()
    if args.seconds < 1 or args.jobs < 1:
        parser.error("--seconds and --jobs must be positive")
    root, exe = args.corpus.resolve(), args.spock.resolve(strict=True)
    cases, membership, references = load(root)
    selected = [n for n in cases if not args.suite or set(membership[n]).intersection(args.suite)]
    if args.pair:
        missing = set(args.pair).difference(selected)
        if missing:
            parser.error(f"unknown or out-of-suite pairs: {sorted(missing)}")
        selected = [n for n in selected if n in args.pair]
    if not selected:
        parser.error("empty selection")
    dest = args.output
    dest.mkdir(parents=True)
    meta = dict(revision=REVISION, spock_sha256=sha256(exe.read_bytes()).hexdigest(),
                pairs=len(selected), seconds=args.seconds, jobs=args.jobs)
    (dest / "run.json").write_text(json.dumps(meta, indent=2) + "\n")
    counts = Counter()

    def run(name):
        key, *raw = run_case(name, cases[name], root, exe, dest, args.seconds)
        row = classify(references[name], *raw)
        files = ("probe.spock", "migration.log", "check.log")
        artifacts = {f: sha256((dest / key / f).read_bytes()).hexdigest()
                     for f in files if (dest / key / f).is_file()}
        return dict(id=key, pair=name, suites=membership[name], artifacts=artifacts, **row)

    with (dest / "results.jsonl").open("w") as stream, ThreadPoolExecutor(args.jobs) as pool:
        for row in pool.map(run, selected):
            counts[row["status"]] += 1
            print(json.dumps(row), file=stream, flush=True)
    print(json.dumps(counts, sort_keys=True))
    return int(any(status not in MATCHES for status in counts))


if __name__ == "__main__":
    raise SystemExit(main())
