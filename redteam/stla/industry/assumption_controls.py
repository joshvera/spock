"""Run paired assumption controls for the pinned stateless Apalache inputs.

A zero-state search never establishes graph parity. Check the original input,
then negate each top-level assumption in isolation and require both tools to
reject the corresponding declaration. Report these results separately.
"""
import argparse
from pathlib import Path
import re
import tempfile

from compare import SUCCESS, WARNING, _summary, load_check
from controls import _stage
from corpus import cases, read_manifest, stage
from runner import execute

PROJECT = "apalache-mc/apalache"
REVISION = "abeed9a599f21011d2e44fedd47989138e40b18d"
COUNTS = {
    "test51": 1, "test58": 1, "test60": 4, "test62": 2, "test65": 1,
    "test201": 3, "test202": 3, "test203": 1, "test204": 83, "test205": 82,
    "test207": 1, "test208": 1,
}


def mutations(source, count):
    # In this specific revision every top-level assumption starts in column
    # one and any continuation is indented. Keep all original columns intact
    # for TLA+'s layout-sensitive conjunctions. Ignore proof-local assumptions.
    markers = list(re.finditer(r"^ASSUM(?:E|PTION)\b", source, re.MULTILINE))
    if len(markers) != count or not count:
        raise ValueError("review assumption boundaries for this input")
    for match in markers:
        boundary = re.compile(r"^\S", re.MULTILINE).search(source, match.end())
        if not boundary or boundary.start() == match.end():
            raise ValueError("missing end of assumption")
        body = source[match.end():boundary.start()].rstrip()
        if not body.strip():
            raise ValueError("empty assumption")
        prefix = source[:match.end()] + " ~(\n" + " " * len(match[0])
        yield (source.count("\n", 0, match.start()) + 1,
               prefix + body + "\n)\n" + source[boundary.start():])


def verify(module, count, number, line, reference, migration, code, check):
    rc, text = reference
    exit_code, log = check
    negative = number != 0
    target = f"assumption_{number}"
    expected = {"kind": "assumption", "name": target} if negative else {"kind": "ok"}
    report = load_check(log)
    bindings = re.findall(r"^    assumptions = \[([^\]]*)\];$", code, re.MULTILINE)
    names = [f"assumption_{i}" for i in range(1, count + 1)]
    entries = [x.strip() for x in bindings[0].strip().rstrip(",").split(",")] if len(bindings) == 1 else []
    if entries != names or "TODO" in code or "typecheck errors" in migration:
        raise ValueError("missing or reordered assumption list")
    if (rc != (10 if negative else 0) or exit_code != rc
            or report.get("outcome") != expected or report.get("trace") != []
            or report.get("unchecked") != []
            or report.get("passed") is not (not negative)
            or any(type(report.get(k)) is not int or report[k] != 0
                   for k in ("generated", "distinct", "depth"))):
        raise ValueError(f"wrong result for {module}, control {number}")
    errors = re.findall(r"^Error: .*", text, re.MULTILINE)
    if WARNING.search(text) or "Exception " in text or not re.search(r"^Finished in \d+s at ", text, re.M):
        raise ValueError("incomplete reference run or unexpected diagnostic")
    if negative:
        marker = (rf"Error: Assumption line {line}, col \d+ to line \d+, col \d+ "
                  rf"of module {re.escape(module)} is false\.")
        if len(errors) != 1 or not re.fullmatch(marker, errors[0]) or SUCCESS in text:
            raise ValueError("reference rejected a different assumption")
    elif (errors or text.splitlines().count(SUCCESS) != 1 or _summary(text) != dict(
            ref_generated=0, ref_distinct=0, ref_queue=0, ref_depth=0)):
        raise ValueError("missing zero-state reference summary")


def run(case, root, spock, stla):
    module = Path(case["module"]).stem
    source = (root / PROJECT / case["module"]).read_text()
    config = (root / PROJECT / case["config"]).read_text()
    count = COUNTS[module]
    for i, (line, variant) in enumerate([(0, source), *mutations(source, count)]):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            item = _stage(case, root, folder, variant, config)
            rc, _, text, _ = execute(item, folder, stla, "reference", 30)
            status, _, log, code = execute(item, folder, spock, "migrate", 30)
            if status or not code:
                raise ValueError(f"{module} control {i} failed to import")
            result, _, check, _ = execute(item, folder, spock, "check", 30, code)
            verify(module, count, i, line, (rc, text), log, code, (result, check))
    print(f"{module} passed the original and {count} negative controls", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--spock", type=Path, required=True)
    parser.add_argument("--stla", type=Path, required=True)
    where = parser.add_mutually_exclusive_group(required=True)
    where.add_argument("--sources", type=Path)
    where.add_argument("--fetch", action="store_true")
    opts = parser.parse_args()
    manifest = read_manifest()
    selected = [c for c in cases(manifest) if c["project"] == PROJECT
                and Path(c["module"]).stem in COUNTS]
    if (manifest[PROJECT]["revision"] != REVISION or len(selected) != len(COUNTS)
            or {Path(c["module"]).stem for c in selected} != COUNTS.keys()):
        raise ValueError("review the stateless input inventory")
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        stage(manifest, selected, root, sources=opts.sources, fetch=opts.fetch)
        for case in selected:
            run(case, root, opts.spock.resolve(strict=True), opts.stla.resolve(strict=True))


if __name__ == "__main__":
    main()
