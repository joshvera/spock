"""Collect independent TLC DOT graphs using a local sTLA+ native executable."""

import argparse
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
import gzip
from hashlib import sha256
import json
from pathlib import Path
import re
import shutil
import sys
import tempfile
from zipfile import ZipFile

from corpus import REVISION, SPLITS, load

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "stla" / "industry"))
from runner import MAX_DOT_MIB, invoke, populate


KEYWORDS = set("""CONSTANT CONSTANTS INIT NEXT SPECIFICATION INVARIANT INVARIANTS
PROPERTY PROPERTIES CONSTRAINT CONSTRAINTS ACTION_CONSTRAINT ACTION_CONSTRAINTS
SYMMETRY VIEW CHECK_DEADLOCK POSTCONDITION ALIAS _POSSIBLE""".split())
OBSERVERS = {"INVARIANT", "INVARIANTS", "PROPERTY", "PROPERTIES"}
TOKEN = re.compile(r'\\\*[^\n]*|\(\*|\*\)|"(?:\\.|[^"\\])*"|[A-Za-z_0-9]+|"')


def graph_config(text):
    """Drop only property lists. Keep behaviors, constraints and reductions intact."""
    pieces = []
    start = depth = 0
    skipping = False
    for match in TOKEN.finditer(text):
        word = match.group()
        if word == "(*":
            depth += 1
        elif word == "*)":
            depth -= 1
            if depth < 0:
                raise ValueError("unbalanced comment")
        elif not depth and word == '"':
            raise ValueError("unterminated string")
        elif not depth and word in KEYWORDS:
            if not skipping:
                pieces.append(text[start:match.start()])
            start = match.start()
            skipping = word in OBSERVERS
    if depth:
        raise ValueError("unbalanced comment")
    if not skipping:
        pieces.append(text[start:])
    return "".join(pieces)


COMMUNITY_SHA256 = "60d010f11a2711cd9848d52add7cee0493e235e6b67f00b078c594626cf48eb8"


def community_sources(path):
    if not path:
        return {}
    if sha256(path.read_bytes()).hexdigest() != COMMUNITY_SHA256:
        raise ValueError("unexpected CommunityModules bundle")
    with ZipFile(path) as jar:
        return {n: jar.read(n) for n in jar.namelist() if re.fullmatch(r"[a-zA-Z0-9_]+\.tla", n)}


def closed_graph(path, file_mib):
    if not 4 <= path.stat().st_size < file_mib << 20:
        return False
    with path.open("rb") as source:
        source.seek(-4, 2)
        return source.read() in (b"\n}\n}", b"}\n}\n")


def completed(log):
    summary = re.findall(r"(\d+) states generated, (\d+) distinct states found, 0 states left on queue\.", log)
    if len(summary) == 1 and "Model checking completed. No error" in log:
        return tuple(map(int, summary[0]))
    return None


def digest(path):
    h = sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            h.update(chunk)
    return h.hexdigest()


def collect(name, case, root, exe, dest, seconds, file_mib, library):
    key = sha256(name.encode()).hexdigest()[:16]
    out = dest / key
    out.mkdir()
    row = dict(id=key, pair=name, status="no-graph")
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp)
        populate(case, root.parent, work)
        # Only TLA+ sources. Never load Java classes from the bundle or
        # replace any of the checked-in modules under test.
        for filename, data in library.items():
            if not (work / filename).exists():
                (work / filename).write_bytes(data)
        cfg = work / Path(case["config"]).name
        try:
            text = graph_config(cfg.read_text())
        except ValueError:
            return dict(row, status="config-error")
        cfg.write_text(text)
        (out / "graph.cfg").write_text(text)
        args = ["-Xmx1024m", "-Xss16m", "tlc", "-workers", "1", "-seed", "1", "-fp", "1",
                "-noTE", "-deadlock", "-dump", "dot", "graph.dot", "-config", cfg.name,
                Path(case["module"]).name]
        rc, _, log = invoke(exe, args, work, seconds, spock=False, file_mib=file_mib)
        (out / "reference.log").write_text(log)
        row["rc"] = rc
        counts = completed(log)
        graph = work / "graph.dot"
        if rc == 0 and counts and graph.is_file() and not graph.is_symlink():
            # The reference may report success despite an interrupted DOT
            # writer. Require its closing delimiters before storing a graph.
            if not closed_graph(graph, file_mib):
                return dict(row, status="partial-file")
            with graph.open("rb") as source, gzip.open(out / "graph.dot.gz", "wb", compresslevel=1) as sink:
                shutil.copyfileobj(source, sink)
            generated, distinct = counts
            row["artifacts"] = {f: digest(out / f) for f in ("graph.dot.gz", "reference.log", "graph.cfg")}
            row.update(status="exported", generated=generated, distinct=distinct)
        elif rc == 124:
            row["status"] = "timeout"
    return row


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--corpus", type=Path, required=True)
    parser.add_argument("--stla", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--community", type=Path, help="optional pinned CommunityModules jar")
    parser.add_argument("--jobs", type=int, default=2)
    parser.add_argument("--seconds", type=int, default=90)
    parser.add_argument("--file-mib", type=int, default=128)
    parser.add_argument("--pair", action="append")
    parser.add_argument("--suite", choices=SPLITS, action="append")
    args = parser.parse_args()
    root, exe, dest = args.corpus.resolve(), args.stla.resolve(strict=True), args.output
    cases, membership, ref = load(root)
    names = [n for n in cases if ref[n]["verdict"] != "Error"]
    if args.suite:
        names = [n for n in names if set(membership[n]).intersection(args.suite)]
    if not names:
        parser.error("no positive pairs selected")
    if args.pair:
        if set(args.pair).difference(names):
            parser.error("select positive pairs from the manifest")
        names = list(dict.fromkeys(args.pair))
    if min(args.jobs, args.seconds, args.file_mib) < 1 or args.file_mib > MAX_DOT_MIB:
        parser.error("invalid resource limits")
    library = community_sources(args.community)
    dest.mkdir(parents=True)
    meta = dict(revision=REVISION, stla_sha256=sha256(exe.read_bytes()).hexdigest(),
                community=COMMUNITY_SHA256 if library else None,
                pairs=len(names), file_mib=args.file_mib, seconds=args.seconds)
    (dest / "run.json").write_text(json.dumps(meta, indent=2) + "\n")

    def run(name):
        return collect(name, cases[name], root, exe, dest, args.seconds, args.file_mib, library)

    counts = Counter()
    with (dest / "results.jsonl").open("w") as stream, ThreadPoolExecutor(args.jobs) as pool:
        for row in pool.map(run, names):
            counts[row["status"]] += 1
            print(json.dumps(row), file=stream, flush=True)
    print(json.dumps(counts))
    return int(counts["exported"] != len(names))


if __name__ == "__main__":
    raise SystemExit(main())
