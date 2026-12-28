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


def classify(
    stla_exit: int,
    reference: str,
    spock_exit: int,
    check: str,
    *,
    migration: str = "",
    code: str = "",
) -> dict:
    """Return a verdict and graph counts for one model named probe.

    Call after successful import. Pass the importer log and generated source to
    quarantine diagnostics and placeholders. Both streams must be from the same
    configuration. Matching counts alone cannot validate a counterexample.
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
