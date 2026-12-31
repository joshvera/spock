"""Check the value of PrintT in the pinned values.txt regression fixtures."""

import json
from pathlib import Path
import re
import tempfile

from industry.compare import _field_name, _snake, _unique
from industry.witness_values import Schema, enum_labels, same_value


def instrument(code):
    # Preserve the expression actually passed to PrintT, including its
    # Boolean guard. Some range and enum sets are inlined instead of e().
    result = re.search(r"^fn e\(\) -> ([^\n]+) \{", code, re.M)
    if result:
        ty = re.sub(r"\s*/\*[^*]*\*/", "", result[1])
    elif re.search(r"^type E = -?\d+\.\.=-?\d+;", code, re.M):
        ty = "Set<Int>"
    elif re.search(r"^type E =\s+\|", code, re.M):
        ty = "Set<E>"
    else:
        raise ValueError("unknown PrintT result type")
    # The ordered Init emitter binds x before the PrintT guard. Archived
    # migrations inline the same zero in the state constructor.
    field = "x" if code.count("let x: Int = 0;\n        require {") == 1 else "x: 0"
    edits = [
        ("struct State {", "struct State {\n    observed: " + ty + ","),
        ("impl State {", "impl State {\n    fn observe(self) -> Bool { self.x == 0 }"),
        ("_print_args.1\n        };\n        State { " + field + " }",
         "_print_args\n        };\n        require payload.1;\n"
         "        State { " + field + ", observed: payload.0.1 }"),
        ("model probe {", "model probe {\n    invariants = [State::observe];"),
    ]
    for old, new in edits:
        if code.count(old) != 1:
            raise ValueError("unexpected or ambiguous PrintT fixture layout")
        code = code.replace(old, new)
    # Inlined PrintT expressions may wrap across multiple lines after formatting.
    print_header = re.compile(r'require \{\n            let _print_args = \(\s*\(\s*"value",')
    if len(print_header.findall(code)) != 1:
        raise ValueError("unexpected or ambiguous PrintT fixture layout")
    code = print_header.sub(
        lambda m: m.group(0).replace("require {", "let payload = {", 1), code, count=1
    )
    return code


def printed(log):
    matches = re.findall(
        r'^Computing initial states\.\.\.\n<<\s*"value",\s*(.*?)>>\s*\n'
        r'Finished computing initial states:', log, re.M | re.S,
    )
    if len(matches) != 1:
        raise ValueError("missing or repeated PrintT output")
    return matches[0]


def agrees(report, expected, ty):
    # The intentionally failing observer must expose the same value in
    # the initial state and after x changes. An automatic range error, a
    # missing trace or a different failure cannot satisfy this oracle.
    if report.get("outcome") != {"kind": "invariant", "name": "State::observe"}:
        return False
    trace = report.get("trace", [])
    return len(trace) == 2 and all(
        frame["state"]["x"] == i
        and same_value(expected, frame["state"]["observed"], ty, {}, _field_name)
        for i, frame in enumerate(trace)
    )


def verify_one(folder, spock, seconds, run):
    code = instrument((folder / "probe.spock").read_text())
    expected = printed((folder / "stla.log").read_text())
    migration = (folder / "migrate.log").read_text()
    schema = Schema(code, enum_labels(migration, code, _unique),
                    (folder / "input.cfg").read_text(), (folder / "input.tla").read_text(),
                    migration, _snake)
    ty = schema.fields("State")["observed"]
    log = folder / "observer.log"
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp)
        (work / "probe.spock").write_text(code)
        rc = run([spock, "check", "--json", "--exact", "--no-config", "--no-cache",
                  "--no-gpu", "--ignore-expect", "--workers", "1", "--max-distinct", "3",
                  "probe.spock"], work, log, seconds, True)
    if rc != 12:
        raise ValueError(f"unexpected observer exit {rc}")
    report = json.loads(log.read_text(), object_pairs_hook=_unique)
    if not agrees(report, expected, ty):
        raise ValueError("Spock value differs from sTLA+ or observer trace is invalid")


def verify_prints(root, spock, seconds, run):
    count = 0
    for line in (root / "results.jsonl").read_text().splitlines():
        row = json.loads(line)
        if "/values.txt/" in row["id"] and row["status"] == "clean-match":
            try:
                verify_one(root / row["logs"], spock, seconds, run)
            except (ValueError, KeyError, TypeError) as error:
                raise SystemExit(f"{row['id']}: {error}") from error
            count += 1
    return count
