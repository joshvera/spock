"""Compare default and --no-opt translations via spock diff. No TLC verdicts here."""
import argparse
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from hashlib import sha256
import json
from pathlib import Path
import tempfile

from graphs import verify
from reference import REVISION, invoke, load, populate


def compare(case, root, cli, program, out, seconds, limit, spock_gib=4):
    out.mkdir()
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp)
        populate(case, root.parent, work)
        cfg, module = Path(case["config"]).name, Path(case["module"]).name
        args = ["migrate", module, cfg, "--no-opt", "--model", "probe", "-o", "plain.spock"]
        rc, _, log = invoke(cli, args, work, seconds, spock=True, spock_gib=spock_gib)
        (out / "plain.log").write_text(log)
        if rc:
            return dict(status="plain-import", rc=rc)
        code = (work / "plain.spock").read_bytes()
        (work / "opt.spock").write_bytes(program)
        args = ["diff", "--json", "--max-states", str(limit), "opt.spock", "plain.spock"]
        rc, _, text = invoke(cli, args, work, seconds, spock=True, spock_gib=spock_gib)
        (out / "diff.json").write_text(text)
        row = dict(status="no-comparison", rc=rc, same_source=code == program,
                   plain_sha256=sha256(code).hexdigest(), optimized_sha256=sha256(program).hexdigest(),
                   diagnostics="diagnostics:" in log or b"TODO" in code)
        return grade_diff(row, text)


def grade_diff(row, text):
    try:
        report = json.loads(text)
        a, b = (report["behaviour"][k] for k in "ab")
        if report["a"]["model"] != "probe" or report["b"]["model"] != "probe":
            return row
        for stats in (a, b):
            if stats["truncated"] is not False or type(stats["states"]) is not int or stats["states"] < 1:
                return dict(row, status="incomplete")
        verdict = report["verdict"]
        if not isinstance(verdict, str) or not verdict or (verdict == "identical" and row["rc"] != 0):
            return row
        return dict(row, status=verdict, optimized=a["states"], plain=b["states"])
    except (ValueError, TypeError, KeyError):
        return row


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--corpus", type=Path, required=True)
    parser.add_argument("--spock", type=Path, required=True)
    parser.add_argument("--run", type=Path, required=True, help="complete run.py output directory")
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--pair", action="append", help="select a migrated positive configuration by manifest ID")
    parser.add_argument("--spock-gib", type=int, default=4, help="per-process address-space limit")
    parser.add_argument("--jobs", type=int, default=2)
    parser.add_argument("--seconds", type=int, default=30)
    parser.add_argument("--max-states", type=int, default=100000)
    args = parser.parse_args()
    root, cli, dest = args.corpus.resolve(), args.spock.resolve(strict=True), args.output
    cases, _, refs = load(root)
    meta = json.loads((args.run / "run.json").read_text())
    if meta["revision"] != REVISION or sha256(cli.read_bytes()).hexdigest() != meta["spock_sha256"]:
        parser.error("use the same CLI and corpus as the original migration run")
    with (args.run / "results.jsonl").open() as source:
        rows = [json.loads(line) for line in source]
    if len(rows) != meta["pairs"] or len(set(r["pair"] for r in rows)) != len(rows):
        parser.error("incomplete or duplicate results")
    selected = [r for r in rows if not r["migrate"] and refs[r["pair"]]["verdict"] != "Error"]
    if args.pair:
        names = set(args.pair)
        selected = [r for r in selected if r["pair"] in names]
        if len(selected) != len(names):
            parser.error("select successfully migrated positive pairs in this run")
    if not selected or min(args.jobs, args.seconds, args.max_states, args.spock_gib) < 1:
        parser.error("empty selection or invalid limits")
    dest.mkdir(parents=True)
    info = dict(meta, pairs=len(selected), max_states=args.max_states, seconds=args.seconds,
                jobs=args.jobs, spock_gib=args.spock_gib)
    (dest / "run.json").write_text(json.dumps(info, indent=2) + "\n")

    def run(r):
        key = sha256(r["pair"].encode()).hexdigest()[:16]
        if key != r["id"]:
            raise ValueError("mismatched result ID")
        verify(args.run / key, r, ("probe.spock", "migration.log"))
        program = (args.run / key / "probe.spock").read_bytes()
        row = compare(cases[r["pair"]], root, cli, program, dest / key, args.seconds,
                      args.max_states, args.spock_gib)
        return dict(pair=r["pair"], id=key, **row)

    counts = Counter()
    with (dest / "results.jsonl").open("w") as stream, ThreadPoolExecutor(args.jobs) as pool:
        for row in pool.map(run, selected):
            counts[row["status"]] += 1
            print(json.dumps(row), file=stream, flush=True)
    print(json.dumps(counts))
    return int(counts["identical"] != len(selected))


if __name__ == "__main__":
    raise SystemExit(main())
