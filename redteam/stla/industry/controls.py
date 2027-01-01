"""Verify a constant-invariant advisory with positive and negative state predicates."""

from hashlib import sha256
from pathlib import Path
import re
import tempfile

from compare import UNREDUCED, WARNING, _configured, _field_name, _unique, classify
from runner import execute, relative
from witness_constants import configuration_text
from witness_values import enum_labels

ADVISORY = re.compile(
    r"^Warning: The invariant ([A-Za-z_]\w*) is a constant-level formula "
    r"\(i\.e\., it contains no variables, primes, or temporal operators\) and evaluates to TRUE\. "
    r"To assert constant-level formulas in your spec, use ASSUME ConstInv\. "
    r"If you optionally want to give the assumption a name, write ASSUME YourAssumption == ConstInv "
    r"instead\. See https://explain\.tlapl\.us/assumptions-and-invariants for additional details\.\n"
    r"\(Use the -nowarning option to disable this warning\.\)\n",
    re.MULTILINE,
)
CONTROLS = {"positive": "=", "negative": "#"}


def _candidate(original, reference, model):
    if original.get("status") != "warnings-review":
        return None
    notice = ADVISORY.search(reference)
    if (not notice or len(WARNING.findall(reference)) != 1
            or reference.find("Computing initial states...") < notice.end()):
        return None
    code, config, source = (model[k] for k in ("code", "config", "source"))
    migration = model["migration"]
    if (
        "diagnostics:" in migration or "TODO" in code or "<-" in configuration_text(config)
        or re.search(r"\b(?:SpockControl|spock_control)\b", source + config + code)
    ):
        return None
    target = notice[1]
    try:
        labels = enum_labels(migration, code, _unique)
    except (ValueError, RecursionError):
        return None
    if not _configured(target, config, code, source, labels, "invariant", ""):
        return None
    # Only replace an actual stand-alone invariant directive. Preserve every
    # other configured obligation, constant, action and bound verbatim.
    entry = rf"^([ \t]*INVARIANTS?\s+){target}[ \t]*$"
    if (len(re.findall(entry, config, re.MULTILINE)) != 1
            or len(re.findall(entry, configuration_text(config), re.MULTILINE)) != 1):
        return None
    field = re.search(r"^struct State \{\s+([A-Za-z_]\w*):", code, re.MULTILINE)
    if not field or _field_name(field[1]) != field[1]:
        return None
    return target, field[1], re.sub(entry, r"\1SpockControl", config, flags=re.MULTILINE)


def _variant(source, target, variable, operator):
    footer = re.search(r"^={4,}[ \t]*$", source, re.MULTILINE)
    if not footer:
        return None
    declaration = f"SpockControl == {target} /\\ ({variable} {operator} {variable})\n"
    return source[:footer.start()] + declaration + source[footer.start():]


def _stage(case, root, folder, source, config):
    derived = case | {"files": case["files"].copy()}
    for path, digest in case["files"].items():
        rel = relative(case["project"]) / relative(path)
        data = (root / rel).read_bytes()
        if sha256(data).hexdigest() != digest:
            raise ValueError(f"source mismatch for {path}")
        if path == case["module"]:
            data = source.encode()
        elif path == case["config"]:
            data = config.encode()
        out = folder / rel
        out.parent.mkdir(exist_ok=True, parents=True)
        out.write_bytes(data)
        derived["files"][path] = sha256(data).hexdigest()
    return derived


def check_advisory(case, root, spock, seconds, original, reference, model, *,
                   stla=None, dest=None, captured=None, spock_gib=4):
    """Run live and save logs, or recheck both controls against archived logs."""
    candidate = _candidate(original, reference, model)
    if not candidate or (stla is None) == (captured is None):
        return None
    target, variable, config = candidate
    for label, operator in CONTROLS.items():
        source = _variant(model["source"], target, variable, operator)
        if source is None:
            return None
        with tempfile.TemporaryDirectory() as tmp:
            staging = Path(tmp)
            derived = _stage(case, root, staging, source, config)
            if stla is not None:
                rc, _, log, _ = execute(derived, staging, stla, "reference", seconds)
            else:
                rc, log = (0 if label == "positive" else 12), captured[label]
            # The archived regression suite alone uses the trusted local CLI.
            imp, _, migration, code = execute(
                derived, staging, spock, "migrate", seconds, sandbox=stla is not None,
            )
            if imp != 0 or not code:
                return None
            exit_code, _, check, _ = execute(
                derived, staging, spock, "check", seconds, code, spock_gib=spock_gib,
                sandbox=stla is not None,
            )
        if dest is not None:
            for suffix, text in (("tla", source), ("cfg", config), ("log", log),
                                 ("spock", code), ("migration", migration), ("check", check)):
                (dest / f"{label}.{suffix}").write_text(text)
        result = classify(rc, log, exit_code, check, code=code, migration=migration,
                          config=config, source=source)
        if label == "positive":
            if (result["status"] != "clean-match"
                    or any(result[k] != original[k] for k in ("generated", "distinct", "depth"))):
                return None
        elif (result["status"] != "witness-match" or result.get("ref_target") != "SpockControl"
              or result["trace_length"] != 1 or result["depth"] != 1):
            return None
    return target


def _unreduced(config):
    """Delete exactly one standalone directive. Reject ambiguous config text."""
    cfg = configuration_text(config)
    pattern = re.compile(r"^[ \t]*SYMMETRY[ \t]+[a-zA-Z_]\w*[ \t]*$", re.MULTILINE)
    if (not cfg or re.search(r"\b(?:VIEW|ALIAS)\b|<-", cfg)
            or len(re.findall(r"\bSYMMETRY\b", cfg)) != 1
            or len(pattern.findall(config)) != 1 or len(pattern.findall(cfg)) != 1):
        return None
    result = pattern.sub("", config)
    if re.search(r"\bSYMMETRY\b", configuration_text(result)):
        return None
    return result


def symmetry_control(case, root, spock, seconds, reference, check, model, *,
                     stla=None, dest=None, captured=None, expected=11):
    """Require the same typed safety failure with and without state-space reduction.

    The caller has already checked both original exit codes. Re-import the
    unreduced configuration and demand byte-identical Spock code. An entire
    second sTLA+ search must agree, including the unreduced graph summary.
    """
    config = _unreduced(model["config"])
    if config is None or (stla is None) == (captured is None):
        return False
    if expected not in UNREDUCED:
        return False
    # Removing the directive may remove a single notice that explains why
    # Spock already explored the full graph. Require every other byte of the
    # migration log to agree, including all enum and variant metadata.
    name = re.search(r"^[ \t]*SYMMETRY[ \t]+(\w+)", model["config"], re.M)[1]
    notes = model["migration"]
    for reason in (
        "shared model-value type includes fixed atoms",
        "expression is outside supported whole-set permutations",
    ):
        notice = f"diagnostics:\n  - SYMMETRY {name} disabled: {reason}, exploring unreduced states\n"
        if notice in notes:
            notes = notes.replace(notice, "", 1)
            break
    plain = dict(model, config=config, migration=notes)
    if classify(expected, reference, expected, check, **plain)["status"] != "witness-match":
        return False
    with tempfile.TemporaryDirectory() as tmp:
        staging = Path(tmp)
        derived = _stage(case, root, staging, model["source"], config)
        rc, _, migration, code = execute(
            derived, staging, spock, "migrate", seconds, sandbox=stla is not None,
        )
        if rc != 0 or not code or code != model["code"] or migration != notes:
            return False
        if stla is not None:
            status, _, log, _ = execute(derived, staging, stla, "reference", seconds)
        else:
            status, log = expected, captured
    if dest is not None:
        (dest / "unreduced.cfg").write_text(config)
        (dest / "unreduced.log").write_text(log)
    result = classify(status, log, expected, check, **plain)
    return (status == expected and result["status"] == "witness-match"
            and all(result[k] == result["ref_" + k] for k in ("distinct", "generated", "depth")))


def _inert_algorithm(source):
    """Disable the PlusCal marker inside one comment. Keep all TLA+ bytes in place."""
    marker = b"(*--algorithm"
    if source.count(marker) != 1:
        return None
    start = source.index(marker)
    if start and source[start - 1:start] != b"\n":
        return None
    stop = source.find(b"*)", start)
    if stop < 0 or b"(*" in source[start + len(marker):stop]:
        return None
    begin = b"\\* BEGIN TRANSLATION"
    end = b"\\* END TRANSLATION"
    if (source.count(begin) != 1 or source.count(end) != 1
            or not source[stop + 2:].lstrip().startswith(begin) or source.index(end) < stop):
        return None
    return source.replace(marker, b"(*  algorithm")


def pluscal_control(case, root, spock, seconds, original, reference, model, *,
                    stla=None, dest=None, captured=None, workers=1, spock_gib=4):
    """Check a completed search against the exact same translated TLA+ without PlusCal parsing."""
    if ((stla is None) == (captured is None) or original["status"] != "warnings-review"
            or "diagnostics:" in model["migration"] or "TODO" in model["code"]):
        return False
    warning = re.search(
        r"^Parsing file /tmp/(\w+\.tla)\nWarning: symbols were renamed\.$", reference, re.M
    )
    if not warning or len(WARNING.findall(reference)) != 1:
        return False
    paths = [p for p in case["files"] if Path(p).name == warning[1]]
    if len(paths) != 1:
        return False
    path = paths[0]
    with tempfile.TemporaryDirectory() as tmp:
        staging = Path(tmp)
        derived = _stage(case, root, staging, model["source"], model["config"])
        if derived["files"] != case["files"]:
            return False
        file = staging / case["project"] / path
        variant = _inert_algorithm(file.read_bytes())
        if variant is None:
            return False
        file.write_bytes(variant)
        derived["files"][path] = sha256(variant).hexdigest()
        if stla is not None:
            rc, _, log, _ = execute(derived, staging, stla, "reference", seconds, workers=workers)
        else:
            rc, log = 0, captured
        if rc or WARNING.search(log) or f"Parsing file /tmp/{warning[1]}\n" not in log:
            return False
        imp, _, migration, code = execute(
            derived, staging, spock, "migrate", seconds, sandbox=stla is not None,
        )
        if imp or code != model["code"] or migration != model["migration"]:
            return False
        status, _, check, _ = execute(
            derived, staging, spock, "check", seconds, code, workers=workers,
            spock_gib=spock_gib, sandbox=stla is not None,
        )
    if dest is not None:
        (dest / "pluscal.log").write_text(log)
        (dest / "pluscal.check").write_text(check)
    result = classify(rc, log, status, check, **model)
    return (result["status"] == "clean-match"
            and all(result[k] == original[k] for k in ("generated", "distinct", "depth")))
