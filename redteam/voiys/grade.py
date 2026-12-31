"""Report observations separately from TLC agreement. A rejection is not a proof."""

import json
import re


KINDS = {
    "Proved": "ok",
    "Invariant": "invariant",
    "ActionProperty": "step_property",
    "Temporal": "property",
    "Deadlock": "deadlock",
}
CODES = {
    "ok": 0, "assumption": 10, "deadlock": 11, "invariant": 12,
    "step_property": 13, "property": 13, "error": 150,
}
RESOURCE = re.compile(
    r"out of (available )?memory|allocation .*failed|stack overflow|timed? ?out|"
    r"recursion deeper|depth limit|state limit|resource limit|panicked at|"
    r"failed to (read|write|open)|permission denied|no such file|could not (read|write)",
    re.I,
)
MATCHES = {"clean-counts", "failure-counts", "failure-target", "negative-import", "negative-check"}


def report(text, rc):
    rows = []
    try:
        for line in text.splitlines():
            row = json.loads(line)
            if not isinstance(row, dict):
                return None
            if row.get("kind") != "note":
                rows.append(row)
    except ValueError:
        return None
    if len(rows) != 1:
        return None
    row = rows[0]
    outcome = row.get("outcome")
    if (row.get("version") != 1 or row.get("model") != "probe"
            or not isinstance(outcome, dict) or not isinstance(outcome.get("kind"), str)
            or outcome["kind"] not in CODES or CODES[outcome["kind"]] != rc
            or not isinstance(row.get("unchecked"), list) or not isinstance(row.get("trace"), list)
            or any(type(row.get(k)) is not int or row[k] < 0 for k in ("distinct", "generated", "depth"))):
        return None
    return row


def classify(oracle, migrate, migration, program, check=None, output=""):
    expected = oracle["verdict"]
    target = oracle["detail"]
    result = dict(expected=expected, expected_target=target, migrate=migrate, check=check,
                  ref_distinct=oracle["distinct_states"], ref_generated=oracle["transitions"],
                  ref_depth=oracle["depth"])

    def verdict(status):
        return dict(result, status=status)

    if migrate:
        if migrate != 1 or not migration.strip() or RESOURCE.search(migration):
            return verdict("incomplete")
        return verdict("negative-import" if expected == "Error" else "import")
    if not program:
        return verdict("incomplete")
    result["diagnostics"] = "diagnostics:" in migration or "TODO" in program
    row = report(output, check)
    if row is None:
        return verdict("incomplete")
    outcome = row["outcome"]
    actual = outcome["kind"]
    result.update(observed=actual, target=outcome.get("name", ""), unchecked=row["unchecked"],
                  trace_length=len(row["trace"]), **{k: row[k] for k in ("distinct", "generated", "depth")})
    if actual == "error" and (not outcome.get("message") or RESOURCE.search(outcome["message"])):
        return verdict("incomplete")
    if expected == "Error":
        return verdict("negative-check" if actual in ("error", "assumption") else "unexpected-accept")
    if KINDS[expected] != actual:
        return verdict("different-verdict")
    if result["diagnostics"]:
        return verdict("diagnostics")
    same_counts = all(result[k] == result["ref_" + k] for k in ("distinct", "generated", "depth"))
    result["same_counts"] = same_counts
    if actual == "ok":
        if row["trace"] or row["unchecked"] or not row["distinct"]:
            return verdict("incomplete")
        return verdict("clean-counts" if same_counts else "different-counts")
    if not row["trace"]:
        return verdict("incomplete")
    if actual != "deadlock":
        # Named TLC violations only. Multiple properties or a source span need review.
        snake = re.sub(r"(?<=[a-z])(?=[A-Z])|(?<=[A-Z])(?=[A-Z][a-z])", "_", target).lower()
        if not re.fullmatch(r"[A-Za-z_]\w*", target) or result["target"] != "State::" + snake:
            return verdict("target-review")
    if row["unchecked"]:
        return verdict("early-failure")
    return verdict("failure-counts" if same_counts else "failure-target")
