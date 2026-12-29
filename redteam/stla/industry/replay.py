"""Ask sTLA+ to reproduce a different finite safety counterexample.

Restrict the state search to projections of the proposed path. This cannot
create an Init or Next step. Never use the restricted run for deadlocks,
temporal properties, graph counts, performance or a claim of success.
"""
import json
from pathlib import Path
import re
import tempfile

if __package__:
    from .compare import _field_name, classify
    from .runner import invoke, populate
else:
    from compare import _field_name, classify
    from runner import invoke, populate

MODULE = "SpockWitnessReplay"
PREDICATE = "SpockWitnessFilter"
IDENT = r"[A-Za-z][A-Za-z0-9_]*"


def _names(names):
    groups = {}
    for name in names:
        groups.setdefault(_field_name(name), set()).add(name)
    return {n: next(iter(v)) for n, v in groups.items() if len(v) == 1}


def _literal(value, labels):
    if type(value) is bool:
        return "TRUE" if value else "FALSE"
    if type(value) is int and -(2**31) < value < 2**31:
        return str(value)
    if isinstance(value, str) and re.fullmatch(r"[a-zA-Z0-9 ._:/-]*", value):
        return '"' + value + '"'
    if type(value) is dict and value and value.keys() <= labels.keys():
        fields = []
        for name, item in value.items():
            text = _literal(item, {})
            if text is None:
                return None
            fields.append(f"{labels[name]} |-> {text}")
        return "[" + ", ".join(fields) + "]"
    return None


def projection(result, check, reference):
    if (result.get("status") != "same-failure-class-review"
            or result.get("kind") != "invariant" or not result.get("target_match")
            or result.get("witness_review") not in ("state-value", "length")):
        return None
    report = json.loads(check)
    if not 1 <= len(report["trace"]) <= 64:
        return None
    names = _names(re.findall(rf"^(?:/\\ )?({IDENT}) = ", reference, re.MULTILINE))
    labels = _names(re.findall(rf"\b({IDENT}) +\|-> ", reference))
    states = []
    for frame in report["trace"]:
        if not isinstance(frame, dict) or not isinstance(frame.get("state"), dict):
            return None
        state = frame["state"]
        parts = []
        for v in sorted(names.keys() & state.keys()):
            literal = _literal(state[v], labels)
            if literal is not None:
                parts.append(f"({names[v]} = {literal})")
        if not parts:
            return None
        states.append("(" + " /\\ ".join(parts) + ")")
    path = "\n  \\/ ".join(dict.fromkeys(states))
    return path if len(path) <= 131072 else None


def replay(case, root, stla, seconds, predicate, dest):
    """Keep the original module and configuration intact, adding only a filter."""
    name = Path(case["module"]).stem
    if not re.fullmatch(IDENT, name):
        return None
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp)
        populate(case, root, work)
        config = (work / Path(case["config"]).name).read_text()
        if re.search(r"\b(?:CONSTRAINTS?|ACTION_CONSTRAINTS?|VIEW|SYMMETRY|ALIAS)\b", config):
            return None
        if any(re.search(r"\b(?:SpockWitnessReplay|SpockWitnessFilter|TLCGet|TLCSet|RandomElement)\b",
                         f.read_text(errors="replace")) for f in work.iterdir()):
            return None
        module = f"---- MODULE {MODULE} ----\nEXTENDS {name}\n{PREDICATE} ==\n  \\/ {predicate}\n====\n"
        cfg = f"{config}\nCONSTRAINT {PREDICATE}\n"
        for ext, text in [("tla", module), ("cfg", cfg)]:
            path = work / f"{MODULE}.{ext}"
            if path.exists():
                return None
            path.write_text(text)
            (dest / path.name).write_text(text)
        args = ["-Xmx4096m", "-Xss16m", "tlc", "-workers", "1", "-seed", "1",
                "-fp", "1", "-noTE", "-config", f"{MODULE}.cfg", f"{MODULE}.tla"]
        rc, _, log = invoke(stla, args, work, seconds, spock=False)
        (dest / "replay.log").write_text(log)
        return rc, log


def confirmed(original, replay_exit, replay_log, check_exit, check, **model):
    if (original.get("status") != "same-failure-class-review"
            or original.get("kind") != "invariant" or not original.get("target_match")
            or original.get("witness_review") not in ("state-value", "length")
            or replay_exit != 12 or check_exit != 12):
        return False
    second = classify(replay_exit, replay_log, check_exit, check, **model)
    return (second["status"] == "witness-match"
            and second.get("ref_target") == original.get("ref_target"))
