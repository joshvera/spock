"""Materialize sTLA+'s inline fixtures using Compare.java's readCases grammar.

Discovery never runs fixture commands. Only a single exhaustive TLC check can
be compared to Spock. Keep every other case in the inventory with its reason.
"""

import re
from pathlib import Path


def _cases(source: Path):
    """Read line by line so blank lines and trailing spaces in the inputs survive."""
    name = target = None
    files, steps = {}, []
    with source.open(encoding="utf-8") as stream:
        for line in stream:
            line = line.removesuffix("\n")
            if line.startswith("@case "):
                if name is not None:
                    yield name, files, steps
                name = line[6:].strip()
                files, steps, target = {}, [], None
            elif name is None:
                continue
            elif line in ("@tla", "@cfg") or line.startswith("@file "):
                target = {"@tla": "M.tla", "@cfg": "M.cfg"}.get(line, line[6:])
                files[target] = ["---- MODULE M ----\n"] if line == "@tla" else []
            elif re.match(r"^@(run|in|cut|put|remove|readonly) ", line):
                steps.append(line)
                target = None
            elif target is not None:
                files[target].append(line + "\n")
    if name is not None:
        yield name, files, steps


def _command(files, steps):
    """The runner supplies -fp and -seed. Preserve changes to check semantics."""
    if any(f.endswith(".java") for f in files):
        return [], "Java override"
    if len(steps) > 1 or any(not s.startswith("@run ") for s in steps):
        return [], "multiple commands or fixture edits"
    cmd = steps[0].split()[1:] if steps else ["tlc2.TLC", "-fp", "1", "-seed", "1", "M"]
    if cmd[:1] != ["tlc2.TLC"] or cmd[-1:] != ["M"]:
        return [], "other tool or JVM options"
    # Simulation, depth-first iterative deepening and continuation after
    # failure would compare unlike runs. Keep their exclusions explicit.
    if cmd[1:5] != ["-fp", "1", "-seed", "1"] or cmd[5:-1] not in ([], ["-deadlock"]):
        return [], "special TLC mode"
    if "M.tla" not in files or "M.cfg" not in files:
        return [], "missing M.tla or M.cfg"
    return cmd[5:-1], None


def materialize(upstream: Path, dest: Path) -> list[dict]:
    """Return all cases, with absolute fixture paths and IDs stable across checkouts."""
    folder = upstream / "tests/compare/cases"
    if not folder.is_dir():
        raise FileNotFoundError(folder)
    dest = dest.resolve()
    records = []
    for source in sorted(folder.glob("*.txt")):
        names = set()
        for name, files, steps in _cases(source):
            if (
                not name
                or name in names
                or name in (".", "..")
                or Path(name).name != name
            ):
                raise ValueError(f"invalid or duplicate case {name!r} in {source}")
            names.add(name)
            case_id = f"{source.relative_to(upstream).as_posix()}/{name}"
            root = dest / case_id
            if "M.tla" in files:
                # Compare.java appends this even for an explicit @file M.tla.
                files["M.tla"].append("====\n")
            for filename, lines in files.items():
                path = root / filename
                if root not in path.resolve().parents:
                    raise ValueError(f"invalid fixture path {filename!r} in {case_id}")
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text("".join(lines), encoding="utf-8")
            args, excluded = _command(files, steps)
            records.append(
                {
                    "id": case_id,
                    "module": str(root / "M.tla"),
                    "config": str(root / "M.cfg") if "M.cfg" in files else None,
                    "args": args,
                    "excluded": excluded,
                }
            )
    return records
