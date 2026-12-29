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
    from .compare import _field_name, _snake, _unique, classify
    from .witness_values import Schema, enum_labels, from_json
    from .runner import invoke, populate
else:
    from compare import _field_name, _snake, _unique, classify
    from witness_values import Schema, enum_labels, from_json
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


def _typed_literal(value, ty, labels):
    kind = ty[0]
    if kind in ("Bool", "Int", "Nat", "String"):
        return _literal(value, {})
    if kind == "enum":
        # Constructor names need not have the spelling of the original strings.
        return _literal(json.loads(ty[1][value]), {})
    if kind in ("Set", "Seq", "tuple"):
        parts = []
        for i, item in enumerate(value):
            literal = _typed_literal(item, ty[i + 1 if kind == "tuple" else 1], labels)
            if literal is None:
                return None
            parts.append(literal)
        entries = ", ".join(parts)
        return "{" + entries + "}" if kind == "Set" else "<<" + entries + ">>"
    if kind == "record" and value and value.keys() <= labels.keys():
        fields = []
        for key, item in value.items():
            literal = _typed_literal(item, ty[2][key], labels)
            if literal is None:
                return None
            fields.append(f"{labels[key]} |-> {literal}")
        return "[" + ", ".join(fields) + "]"
    return None


def _project(name, value, ty, labels):
    from_json(value, ty)  # Validate the exact JSON shape before rendering it.
    if ty[0] != "Map":
        text = _typed_literal(value, ty, labels)
        return f"({name} = {text})" if text is not None else None
    # Map values can have string, integer or tuple keys. Guard lookups by
    # exact domain equality so that unrelated states cannot cause errors.
    keys, checks = [], []
    for key, item in value:
        k = _typed_literal(key, ty[1], labels)
        v = _typed_literal(item, ty[2], labels)
        if k is None or v is None:
            return None
        keys.append(k)
        checks.append(f"({name}[{k}] = {v})")
    domain = f"(DOMAIN {name} = {{" + ", ".join(keys) + "})"
    return "(" + " /\\ ".join([domain, *checks]) + ")"


def projection(result, check, reference, *, code="", migration="", config="", source="", extension=""):
    if (result.get("status") != "same-failure-class-review"
            or result.get("kind") != "invariant" or not result.get("target_match")
            or result.get("witness_review") not in ("state-value", "length")):
        return None
    fields = None
    try:
        report = json.loads(check, object_pairs_hook=_unique)
        if code:
            enums = enum_labels(migration, code, _unique)
            fields = Schema(code, enums, config, source, migration, _snake).fields("State")
    except (ValueError, RecursionError):
        return None
    if not isinstance(report, dict) or not isinstance(report.get("trace"), list):
        return None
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
            if fields is not None:
                try:
                    clause = _project(names[v], state[v], fields[v], labels)
                except (ValueError, KeyError, RecursionError):
                    return None
                if clause is not None:
                    parts.append(clause)
            else:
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
