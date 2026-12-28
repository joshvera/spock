"""Compare exhaustive sTLA+ and Spock runs before including them in timings."""

import json
import re

EXIT = {"ok": 0, "deadlock": 11, "invariant": 12, "property": 13, "step_property": 13}
SUCCESS = "Model checking completed. No error has been found."
NUMBER = r"(?:\d{1,3}(?:,\d{3})+|\d+)"
# Ignore TLC's periodic progress lines. Only the final summary measures the graph.
COUNTS = re.compile(
    rf"^({NUMBER}) states generated, ({NUMBER}) distinct states found, "
    rf"({NUMBER}) states left on queue\.$",
    re.MULTILINE,
)
DEPTH = re.compile(
    rf"^The depth of the complete state graph search is ({NUMBER})\.$", re.MULTILINE
)
LIMIT = re.compile(
    r"outofmemoryerror|out of (?:available )?memory|memory allocation .*failed|"
    r"stack overflow|stackoverflowerror|stopped after |timed out|timeout exceeded",
    re.IGNORECASE,
)


def _summary(text: str) -> dict:
    counts, depth = COUNTS.findall(text), DEPTH.findall(text)
    if len(counts) != 1 or len(depth) != 1:
        return {}
    values = (*counts[0], depth[0])
    if any(len(n) > 26 for n in values):
        return {}
    generated, distinct, queued, level = (int(n.replace(",", "")) for n in values)
    return dict(
        ref_generated=generated, ref_distinct=distinct, ref_depth=level, ref_queue=queued
    )


def _unique(items):
    result = dict(items)
    if len(items) != len(result):
        raise ValueError("duplicate report key")
    return result


def _invalid_number(value):
    raise ValueError(f"non-finite report number {value}")


# Keep this recognizer deliberately narrow. JSON alone cannot distinguish
# sets, tuples, maps or enum labels, so use the generated State field types.
# A concrete path proves witness agreement, never exhaustive search parity.
FAILURE = re.compile(
    r"^Error: (?:Invariant ([A-Za-z_]\w*) is violated\.|Deadlock reached\.)\n"
    r"Error: The behavior up to this point is:\n",
    re.MULTILINE,
)
STATE = re.compile(
    r"^State (\d+): <(Initial predicate|[^\n]+ line \d+, col \d+ to line \d+, "
    r"col \d+ of module \w+)>$", re.MULTILINE
)


def _snake(name: str) -> str:
    # Match the importer's ASCII casing rules, including CASBeforeWrite.
    return re.sub(r"(?<=[a-z])(?=[A-Z])|(?<=[A-Z])(?=[A-Z][a-z])", "_", name).lower()


def _literal(value, ty: str) -> str | None:
    """Exact TLC rendering for scalar values with unambiguous types."""
    if ty == "Bool" and type(value) is bool:
        return "TRUE" if value else "FALSE"
    if ty == "String" and type(value) is str and re.fullmatch(r'[^"\\\x00-\x1f]*', value):
        return '"' + value + '"'
    if type(value) is int and (
        ty == "Int"
        or (ty == "Nat" and value >= 0)
        or re.fullmatch(r"[-+\w ]+\.\.=?[-+\w ]+", ty)
    ):
        return str(value)
    return None


def _same_value(text: str, value, ty: str) -> bool:
    if type(value) is not list:
        return text == _literal(value, ty)
    collection = re.fullmatch(r"(Set|Seq)<(Int|Bool|String|Nat)>", ty)
    if collection is None:
        return False
    items = [_literal(v, collection[2]) for v in value]
    if None in items:
        return False
    if collection[1] == "Seq":
        return text == "<<" + ", ".join(items) + ">>"
    if not (text.startswith("{") and text.endswith("}")):
        return False
    # Never split through a string element, or silently collapse duplicates.
    if any("," in item for item in items):
        return False
    members = text[1:-1].split(", ") if text != "{}" else []
    return len(set(items)) == len(items) and sorted(members) == sorted(items)


def _configured(target, config: str, code: str) -> bool:
    """Exclude projections, overrides, symmetry and ambiguous target names."""
    cfg = re.sub(r"\\\*.*", "", config)
    if not cfg.strip() or re.search(r"\b(?:SYMMETRY|VIEW|ALIAS)\b|<-|\(\*", cfg):
        return False
    if re.search(r"\bsymmetry\b", code):
        return False
    if target is None:
        return not re.search(r"\bCHECK_DEADLOCK\s+FALSE\b", cfg)

    # Only accept the ordinary ASCII case conversion, with a unique inverse
    # among the configured names. Do not guess at prefixed or renamed targets.
    name = _snake(target)
    names = re.findall(r"\b[A-Za-z_]\w*\b", cfg)
    if [n for n in names if _snake(n) == name] != [target]:
        return False
    declarations = re.split(
        r"\b(?:INIT|NEXT|SPECIFICATION|CONSTANTS?|PROPERT(?:Y|IES)|"
        r"CHECK_DEADLOCK|(?:ACTION_)?CONSTRAINTS?)\b", cfg
    )
    if not any(
        re.search(r"\bINVARIANTS?\s+(?:\w+\s+)*" + target + r"\b", d)
        for d in declarations
    ):
        return False
    invariants = re.findall(r"\binvariants\s*=\s*\[([^\]]*)\]", code)
    if len(invariants) != 1:
        return False
    entries = [i.strip() for i in invariants[0].split(",")]
    return entries.count("State::" + name) == 1


def _fields(code, ty):
    declarations = re.findall(rf"^struct {re.escape(ty)}\s*\{{([^{{}}]*)\}}", code, re.MULTILINE)
    if len(declarations) != 1:
        return None
    fields = {}
    for declaration in declarations[0].strip().removesuffix(",").split(","):
        name, _, ty = declaration.strip().partition(":")
        if not name or not ty or name in fields:
            return None
        fields[name] = ty.strip()
    return fields


def _same_record(text, value, fields, names):
    """Consume one complete TLC record, including all field names and scalar types."""
    if not fields or value.keys() != fields.keys() or not text.startswith("["):
        return False
    rest = text[1:].lstrip()
    seen = set()
    for i in range(len(fields)):
        label = re.match(r"([A-Za-z_]\w*) \|-> ", rest)
        if not label:
            return False
        field = _snake(label[1])
        if field not in fields or field in seen or names.setdefault(field, label[1]) != label[1]:
            return False
        seen.add(field)
        # Consume the entire typed literal before looking for separators.
        literal = _literal(value[field], fields[field])
        rest = rest[label.end():]
        if literal is None or not rest.startswith(literal):
            return False
        rest = rest[len(literal):].lstrip()
        if i + 1 < len(fields):
            if not rest.startswith(","):
                return False
            rest = rest[1:].lstrip()
    return rest == "]"


def _compare_states(body, headers, trace, code) -> str | None:
    fields = _fields(code, "State")
    if not fields:
        return "state-schema"
    records = {}
    record_names = {}
    raw_names = None
    for i, (ref, frame) in enumerate(zip(headers, trace)):
        if ref[1] != str(i + 1) or (ref[2] == "Initial predicate") != (i == 0):
            return "numbering"
        if (
            not isinstance(frame, dict)
            or set(frame) != {"state", "action", "args"}
            or not isinstance(frame["args"], list)
            or (i == 0 and (frame["action"] is not None or frame["args"]))
            or (i and (not isinstance(frame["action"], str) or not frame["action"]))
            or not isinstance(frame["state"], dict)
            or frame["state"].keys() != fields.keys()
        ):
            return "state-schema"
        end = headers[i + 1].start() if i + 1 < len(headers) else len(body)
        # TLC indents wrapped record fields. Keep them with the assignment.
        lines = re.split(r"\n(?![ \t])", body[ref.end():end].strip("\n"))
        seen = {}
        for line in lines:
            entry = re.fullmatch(r"(?:/\\ )?([A-Za-z_]\w*) = (.+)", line, re.DOTALL)
            if not entry:
                return "state-format"
            field = _snake(entry[1])
            if field in seen or field not in fields:
                return "state-schema"
            seen[field] = entry[1]
            value, ty = frame["state"][field], fields[field]
            if isinstance(value, dict):
                if not re.fullmatch(r"[A-Za-z_]\w*", ty):
                    return "state-value"
                if ty not in records:
                    records[ty] = _fields(code, ty)
                if not _same_record(entry[2], value, records[ty], record_names.setdefault(ty, {})):
                    return "state-value"
            elif not _same_value(entry[2], value, ty):
                return "state-value"
        if seen.keys() != fields.keys() or (raw_names is not None and raw_names != seen):
            return "state-schema"
        raw_names = seen
    return None


def _finite_witness(result, report, reference, migration, code, config) -> str | None:
    """Return a reason for manual review, or None for an identical finite trace."""
    trace = report["trace"]
    result["trace_length"] = len(trace)
    if result["kind"] not in ("deadlock", "invariant"):
        return "temporal"
    header = FAILURE.search(reference)
    if header is None or len(re.findall(r"^Error:", reference, re.MULTILINE)) != 2:
        return "failure-header"
    target = header[1]
    result["ref_target"] = target
    expected = {"kind": "deadlock"}
    if target:
        expected = {"kind": "invariant", "name": "State::" + _snake(target)}
    result["target_match"] = report["outcome"] == expected
    if not result["target_match"]:
        return "target"
    if (
        "Warning:" in reference
        or "diagnostics:" in migration
        or "TODO" in code
        or SUCCESS in reference
        or "Exception " in reference
        or "string-set enums:" in migration
        or "\ufffd" in reference
    ):
        return "diagnostics"
    if not _configured(target, config, code):
        return "configuration"
    if (
        report.get("passed") is not False
        or report.get("expectation_matched") is not False
        or report.get("expected") != "ok"
        or "back_to" in report
        or "back_step" in report
        or "ref_depth" not in result
    ):
        return "incomplete"
    # In BFS an invariant fails on discovery. A deadlock fails on expansion,
    # by which time siblings may already have generated one more level.
    max_depth = len(trace) + (result["kind"] == "deadlock")
    for prefix in ("", "ref_"):
        level = result[prefix + "depth"]
        if not len(trace) <= level <= max_depth:
            return "incomplete"
        if not level <= result[prefix + "distinct"] <= result[prefix + "generated"]:
            return "incomplete"
    summary = COUNTS.search(reference)
    depth = DEPTH.search(reference)
    if (
        reference[summary.end():depth.start()] != "\n"
        or not re.fullmatch(r"\nFinished in [^\n]+ at \([^\n]+\)\n?", reference[depth.end():])
    ):
        return "incomplete"
    body = reference[header.end():summary.start()]
    headers = list(STATE.finditer(body))
    result["ref_trace_length"] = len(headers)
    if len(headers) != len(trace) or headers[0].start() != 0:
        return "length"
    return _compare_states(body, headers, trace, code)


def classify(
    stla_exit: int,
    reference: str,
    spock_exit: int,
    check: str,
    *,
    migration: str = "",
    code: str = "",
    config: str = "",
) -> dict:
    """Return a verdict and graph counts for one model named probe.

    Call after successful import. Pass the importer log and generated source to
    quarantine diagnostics and placeholders. Both streams must be from the same
    configuration. Supply the original TLC config for finite trace checks.
    Only complete matching searches can enter timings.
    """
    reference = reference.replace("\r\n", "\n")
    result = _summary(reference)

    def verdict(status):
        return dict(result, status=status, eligible=status == "clean-match")

    if stla_exit in (1, 124, 125, 126, 127) or stla_exit < 0 or LIMIT.search(reference):
        return verdict("reference-incomplete")
    if spock_exit < 0 or spock_exit in (124, 125, 126, 127) or LIMIT.search(check):
        return verdict("check-incomplete")

    try:
        report = json.loads(check, object_pairs_hook=_unique, parse_constant=_invalid_number)
    except (ValueError, RecursionError):
        return verdict("invalid-report")
    if (
        not isinstance(report, dict)
        or type(report.get("version")) is not int
        or report["version"] != 1
        or report.get("model") != "probe"
        or not isinstance(report.get("outcome"), dict)
    ):
        return verdict("invalid-report")
    outcome = report["outcome"]
    kind = outcome.get("kind")
    if not isinstance(kind, str):
        return verdict("invalid-report")
    result.update(kind=kind, target=outcome.get("name"))
    for field in ("distinct", "generated", "depth"):
        value = report.get(field)
        if type(value) is not int or value < 0:
            return verdict("invalid-report")
        result[field] = value

    if report.get("unchecked") != []:
        return verdict("unchecked")
    if kind == "error":
        return verdict("evaluation-error-review")
    if kind not in EXIT or spock_exit != EXIT[kind]:
        return verdict("unexpected-status")
    if stla_exit != 0:
        if kind == "ok":
            return verdict("unexpected-success")
        if stla_exit != spock_exit:
            return verdict("different-failure")
        if not isinstance(report.get("trace"), list) or not report["trace"]:
            return verdict("missing-witness")
        reason = _finite_witness(result, report, reference, migration, code, config)
        if reason is None:
            return verdict("witness-match")
        result["witness_review"] = reason
        return verdict("same-failure-class-review")

    if (
        reference.splitlines().count(SUCCESS) != 1
        or re.search(r"^Error:|^Exception ", reference, re.MULTILINE)
        or result.get("ref_queue") != 0
    ):
        return verdict("reference-incomplete")
    if kind != "ok":
        return verdict("unexpected-violation")
    for field in ("distinct", "depth", "generated"):
        if result[field] != result["ref_" + field]:
            return verdict(field + "-difference")
    if (
        report.get("passed") is not True
        or report.get("expectation_matched") is not True
        or report.get("expected") != "ok"
        or report.get("trace") != []
        or not 0 < result["depth"] <= result["distinct"] <= result["generated"]
    ):
        return verdict("incomplete")
    if "Warning:" in reference or "diagnostics:" in migration or "TODO" in code:
        return verdict("warnings-review")
    return verdict("clean-match")
