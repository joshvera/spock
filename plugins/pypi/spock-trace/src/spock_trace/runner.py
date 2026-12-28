"""Subprocess transport, strict coverage defaults, and rich v1 JSON diagnostics."""

from __future__ import annotations

import json
import os
import shutil
import subprocess
from collections.abc import Mapping, Sequence
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from .coverage import CoverageTracker
from .trace import Trace

EXIT_FOR_KIND: Mapping[str, int] = {
    "matches": 0,
    "invariant": 12,
    "step_property": 13,
    "diverges": 14,
    "coverage": 16,
    "error": 150,
}

_MAX_MISSES_SHOWN = 5


class SpockProtocolError(RuntimeError):
    """Missing binary, timeout, or invalid `spock trace` JSON/exit protocol."""

    def __init__(self, message: str, exit_code: int | None = None, stderr: str = "") -> None:
        super().__init__(message)
        self.exit_code = exit_code
        self.stderr = stderr


@dataclass(frozen=True)
class TraceCoverage:
    actions: tuple[str, ...]
    leaf_actions: tuple[str, ...]
    missing_actions: tuple[str, ...]
    observed_fields: tuple[str, ...]
    spec_fields: tuple[str, ...]
    missing_fields: tuple[str, ...]
    stutters: int


def _compact_json(value: Any) -> str:
    return json.dumps(value, separators=(",", ":"))


def _format_behavior(
    steps: Sequence[Mapping[str, Any]],
    fail_line: int | None,
    tag: str,
    observed_fail_step: Mapping[str, Any] | None = None,
) -> str:
    if not steps and observed_fail_step is None:
        return ""
    lines = ["\n\n  trace:"]
    has_fail = False
    for step in steps:
        raw_line = step.get("line")
        ln = raw_line if isinstance(raw_line, int) and not isinstance(raw_line, bool) else 0
        raw_action = step.get("action")
        act = raw_action if isinstance(raw_action, str) and raw_action else "init"
        state_json = _compact_json(step.get("state", {}))
        marker = ""
        if fail_line is not None and ln == fail_line:
            has_fail = True
            marker = f"  <-- {tag}"
        lines.append(f"\n    {ln:2d}  {act:<18} {state_json}{marker}")
    if fail_line is not None and fail_line > 0 and not has_fail:
        if isinstance(observed_fail_step, Mapping):
            raw_action = observed_fail_step.get("action")
            act = raw_action if isinstance(raw_action, str) and raw_action else "init"
            state_json = _compact_json(observed_fail_step.get("state", {}))
            lines.append(f"\n    {fail_line:2d}  x {act:<16} {state_json}  <-- {tag}")
        else:
            lines.append(f"\n    {fail_line:2d}  x {tag}")
    return "".join(lines)


def _format_misses(misses: Sequence[Any]) -> str:
    if not misses:
        return ""
    out = ["\n\n  why:"]
    for miss in misses[:_MAX_MISSES_SHOWN]:
        if not isinstance(miss, Mapping):
            out.append(f"\n    {_compact_json(miss)}")
            continue
        why = miss.get("why")
        if not isinstance(why, Mapping):
            out.append(f"\n    {_compact_json(miss)}")
            continue
        why_kind = why.get("kind")
        if why_kind == "differs":
            step = why.get("step")
            act = "init"
            if isinstance(step, Mapping) and isinstance(step.get("action"), str) and step["action"]:
                act = step["action"]
            parts: list[str] = []
            for diff in why.get("differences", ()):
                if isinstance(diff, Mapping):
                    path = diff.get("path", "?")
                    spec_val = _compact_json(diff.get("spec"))
                    seen_val = _compact_json(diff.get("seen"))
                    parts.append(f"{path}: spec expects {spec_val}, observed {seen_val}")
            out.append(f"\n    {act} -> {', '.join(parts)}")
        elif why_kind == "not_enabled":
            from_step = miss.get("from")
            from_act = "init"
            if isinstance(from_step, Mapping) and isinstance(from_step.get("action"), str) and from_step["action"]:
                from_act = from_step["action"]
            out.append(f"\n    action is not enabled after {from_act}")
        elif why_kind == "arguments":
            out.append(f"\n    action enabled only with arguments: {_compact_json(why.get('arguments', []))}")
        else:
            out.append(f"\n    {_compact_json(why)}")
    return "".join(out)


@dataclass(frozen=True)
class TraceReport:
    version: int
    spec: str
    model: str | None
    trace: str
    outcome: Mapping[str, Any]
    states: int
    matched: int
    most: int
    generated: int
    seconds: float
    behavior: tuple[Mapping[str, Any], ...]
    coverage: TraceCoverage | None
    exit_code: int
    observed_fail_step: Mapping[str, Any] | None = None

    @property
    def kind(self) -> str:
        return str(self.outcome["kind"])

    @property
    def matches(self) -> bool:
        return self.kind == "matches" and self.exit_code == 0

    @property
    def line(self) -> int | None:
        raw = self.outcome.get("line")
        return raw if isinstance(raw, int) and not isinstance(raw, bool) else None

    @property
    def property_name(self) -> str | None:
        raw = self.outcome.get("name")
        return raw if isinstance(raw, str) else None

    def summary(self) -> str:
        label = f"{self.spec} (model {self.model})" if self.model else self.spec
        kind = self.kind
        line = self.line if self.line is not None else 0
        if kind == "matches":
            return f"trace conforms to {label} ({self.matched}/{self.states} states)"
        if kind == "diverges":
            header = (
                f"trace diverges from {label} at line {line} "
                f"({self.matched}/{self.states} states matched)"
            )
            misses = _format_misses(self.outcome.get("misses", ()))
            trace_block = _format_behavior(
                self.behavior,
                self.line,
                "diverges here",
                observed_fail_step=self.observed_fail_step,
            )
            return f"{header}{misses}{trace_block}"
        if kind == "invariant":
            header = (
                f"trace violates invariant {self.property_name} in {label} "
                f"at line {line} ({self.matched}/{self.states} states)"
            )
            trace_block = _format_behavior(self.behavior, self.line, "invariant violated")
            return f"{header}{trace_block}"
        if kind == "step_property":
            header = (
                f"trace violates step property {self.property_name} in {label} "
                f"at line {line} ({self.matched}/{self.states} states)"
            )
            trace_block = _format_behavior(self.behavior, self.line, "step property violated")
            return f"{header}{trace_block}"
        if kind == "coverage":
            errors = self.outcome.get("errors", ())
            bullets = "".join(f"\n    - {e}" for e in errors)
            return (
                f"trace failed coverage gates for {label} ({self.matched}/{self.states} states matched)"
                f"\n\n  coverage errors:{bullets}"
                f"\n\n  hint: pass partial=True or fields=False if a partial scenario is intentional"
            )
        if kind == "error":
            return f"spock trace error for {label}: {self.outcome.get('message', '')}"
        return f"spock trace outcome {kind!r} (exit {self.exit_code})"


class SpockConformanceError(AssertionError):
    """Raised when `spock trace` returns a valid non-matching verdict."""

    def __init__(self, report: TraceReport) -> None:
        self.report = report
        super().__init__(report.summary())


def resolve_strict_coverage(
    *,
    partial: bool = False,
    fields: bool = True,
    actions: bool = True,
    require_all_actions: bool | None = None,
    require_all_fields: bool | None = None,
    max_stutters: int | None = None,
) -> tuple[bool, bool, int | None]:
    """Compute effective coverage gates with strict defaults unless opted out.

    By default (`partial=False`), enforces `require_all_actions=True`,
    `require_all_fields=True`, and `max_stutters=0`. Passing `partial=True`
    relaxes all three; passing `fields=False` disables `require_all_fields`;
    passing `actions=False` disables `require_all_actions`. Explicit keyword
    values always win.
    """
    if partial:
        eff_actions = False if require_all_actions is None else require_all_actions
        eff_fields = False if require_all_fields is None else require_all_fields
        eff_stutters = max_stutters
        return eff_actions, eff_fields, eff_stutters

    eff_actions = actions if require_all_actions is None else require_all_actions
    eff_fields = fields if require_all_fields is None else require_all_fields
    eff_stutters = 0 if max_stutters is None else max_stutters
    return eff_actions, eff_fields, eff_stutters


def find_spock_binary(spock_bin: str | Path | None = None) -> Path:
    """Locate the native `spock` executable: explicit -> SPOCK_BIN -> PATH."""
    explicit = spock_bin or os.environ.get("SPOCK_BIN")
    if explicit:
        path = Path(explicit).expanduser().resolve()
        if not path.is_file() or not os.access(path, os.X_OK):
            raise SpockProtocolError(f"spock binary not found or not executable: {path}")
        return path
    found = shutil.which("spock")
    if found is None:
        raise SpockProtocolError(
            "spock binary not found (install spock-cli, put `spock` on PATH, or set SPOCK_BIN)"
        )
    return Path(found)


def _build_command(
    binary: Path,
    spec: Path,
    *,
    model: str | None = None,
    root: str | Path | None = None,
    max_states: int | None = None,
    require_all_actions: bool = False,
    require_actions: Sequence[str] = (),
    require_all_fields: bool = False,
    require_fields: Sequence[str] = (),
    max_stutters: int | None = None,
    daemon: bool | None = None,
    socket: str | Path | None = None,
) -> list[str]:
    cmd = [str(binary), "trace", str(spec), "-"]
    if model is not None:
        cmd.extend(["--model", model])
    if root is not None:
        cmd.extend(["--root", str(Path(root).expanduser().resolve())])
    if max_states is not None:
        cmd.extend(["--max-states", str(max_states)])
    if require_all_actions:
        cmd.append("--require-all-actions")
    if require_actions:
        cmd.extend(["--require-actions", ",".join(require_actions)])
    if require_all_fields:
        cmd.append("--require-all-fields")
    if require_fields:
        cmd.extend(["--require-fields", ",".join(require_fields)])
    if max_stutters is not None:
        cmd.extend(["--max-stutters", str(max_stutters)])
    if daemon is True:
        cmd.append("--daemon")
    elif daemon is False:
        cmd.append("--no-daemon")
    if socket is not None:
        cmd.extend(["--socket", str(Path(socket).expanduser())])
    cmd.append("--json")
    return cmd


def _parse_coverage(raw: Any) -> TraceCoverage | None:
    if raw is None:
        return None
    if not isinstance(raw, Mapping):
        raise SpockProtocolError("spock trace coverage field is not an object")
    return TraceCoverage(
        actions=tuple(str(x) for x in raw.get("actions", ())),
        leaf_actions=tuple(str(x) for x in raw.get("leaf_actions", ())),
        missing_actions=tuple(str(x) for x in raw.get("missing_actions", ())),
        observed_fields=tuple(str(x) for x in raw.get("observed_fields", ())),
        spec_fields=tuple(str(x) for x in raw.get("spec_fields", ())),
        missing_fields=tuple(str(x) for x in raw.get("missing_fields", ())),
        stutters=int(raw.get("stutters", 0)),
    )


def _extract_ndjson_line(ndjson: str, line_number: int | None) -> Mapping[str, Any] | None:
    if line_number is None or line_number <= 0:
        return None
    raw_lines = [ln for ln in ndjson.splitlines() if ln.strip()]
    if line_number > len(raw_lines):
        return None
    try:
        parsed = json.loads(raw_lines[line_number - 1])
    except json.JSONDecodeError:
        return None
    return parsed if isinstance(parsed, Mapping) else None


def _parse_report(
    completed: subprocess.CompletedProcess[bytes],
    expected_model: str | None,
    ndjson: str = "",
) -> TraceReport:
    stderr = completed.stderr.decode("utf-8", errors="replace").strip()
    if completed.returncode is None or completed.returncode < 0:
        raise SpockProtocolError(
            f"spock trace terminated by signal {-completed.returncode if completed.returncode else 'unknown'}",
            completed.returncode,
            stderr,
        )
    stdout = completed.stdout.decode("utf-8", errors="replace").strip()
    if not stdout:
        raise SpockProtocolError(
            f"spock trace exited with status {completed.returncode} and wrote no JSON report"
            + (f": {stderr}" if stderr else ""),
            completed.returncode,
            stderr,
        )
    try:
        doc = json.loads(stdout)
    except json.JSONDecodeError as err:
        raise SpockProtocolError(
            f"spock trace stdout is not valid JSON: {err}",
            completed.returncode,
            stderr,
        ) from err
    if not isinstance(doc, dict):
        raise SpockProtocolError("spock trace report is not a JSON object", completed.returncode, stderr)
    version = doc.get("version")
    if isinstance(version, bool) or version not in (1, 2, 3):
        raise SpockProtocolError(
            f"unsupported spock trace report version: {version!r}",
            completed.returncode,
            stderr,
        )
    outcome = doc.get("outcome")
    if not isinstance(outcome, dict) or not isinstance(outcome.get("kind"), str):
        raise SpockProtocolError("spock trace report missing outcome.kind", completed.returncode, stderr)
    if outcome["kind"] == "gate_failed":
        outcome = {**outcome, "kind": "coverage"}
    kind = outcome["kind"]
    expected_exit = EXIT_FOR_KIND.get(kind)
    # A run past --max-states is an error with cause "budget", exit 20.
    if kind == "error" and outcome.get("cause") == "budget":
        expected_exit = 20
    if expected_exit is None:
        raise SpockProtocolError(f"unknown outcome kind: {kind!r}", completed.returncode, stderr)
    if completed.returncode != expected_exit:
        raise SpockProtocolError(
            f"exit {completed.returncode} disagrees with outcome {kind!r} (expected {expected_exit})",
            completed.returncode,
            stderr,
        )
    if expected_model is not None and kind != "error" and doc.get("model") != expected_model:
        raise SpockProtocolError(
            f"report model {doc.get('model')!r} disagrees with requested {expected_model!r}",
            completed.returncode,
            stderr,
        )
    raw_line = outcome.get("line")
    fail_line = raw_line if isinstance(raw_line, int) and not isinstance(raw_line, bool) else None
    observed_fail_step = _extract_ndjson_line(ndjson, fail_line) if kind == "diverges" else None
    return TraceReport(
        version=version,
        spec=str(doc.get("spec", "")),
        model=doc.get("model") if isinstance(doc.get("model"), str) else None,
        trace=str(doc.get("trace", "")),
        outcome=outcome,
        states=int(doc.get("states", 0)),
        matched=int(doc.get("matched", 0)),
        most=int(doc.get("most", 0)),
        generated=int(doc.get("generated", 0)),
        seconds=float(doc.get("seconds", 0.0)),
        behavior=tuple(doc.get("behavior", ())),
        coverage=_parse_coverage(doc.get("coverage")),
        exit_code=completed.returncode,
        observed_fail_step=observed_fail_step,
    )


def check_trace(
    trace: Trace | str,
    spec: str | Path,
    *,
    model: str | None = None,
    root: str | Path | None = None,
    spock_bin: str | Path | None = None,
    max_states: int | None = None,
    timeout: float = 30.0,
    require_all_actions: bool = False,
    require_actions: Sequence[str] = (),
    require_all_fields: bool = False,
    require_fields: Sequence[str] = (),
    max_stutters: int | None = None,
    coverage: CoverageTracker | None = None,
    daemon: bool | None = None,
    socket: str | Path | None = None,
) -> TraceReport:
    """Validate `trace` against `spec` using `spock trace --json`.

    Unlike `assert_conforms`, this low-level function only enables coverage gates
    that you pass explicitly. Pass `daemon=True` to opt into `spockd` warm JIT
    reuse (`--daemon`) or `daemon=False` to force local execution (`--no-daemon`).
    """
    ndjson = (
        trace.to_ndjson()
        if isinstance(trace, Trace)
        else (trace.strip() + "\n" if trace.strip() else "")
    )
    if not ndjson:
        raise SpockProtocolError("cannot check an empty trace")

    binary = find_spock_binary(spock_bin)
    spec_path = Path(spec).expanduser().resolve()
    cmd = _build_command(
        binary,
        spec_path,
        model=model,
        root=root,
        max_states=max_states,
        require_all_actions=require_all_actions,
        require_actions=require_actions,
        require_all_fields=require_all_fields,
        require_fields=require_fields,
        max_stutters=max_stutters,
        daemon=daemon,
        socket=socket,
    )
    env = {**os.environ, "NO_COLOR": "1"}
    try:
        completed = subprocess.run(
            cmd,
            input=ndjson.encode("utf-8"),
            capture_output=True,
            check=False,
            timeout=timeout,
            env=env,
        )
    except subprocess.TimeoutExpired as err:
        raise SpockProtocolError(f"spock trace timed out after {timeout}s") from err
    except OSError as err:
        raise SpockProtocolError(f"failed to execute spock binary: {err}") from err

    report = _parse_report(completed, model, ndjson)
    if report.matches and coverage is not None:
        coverage.record(report)
    return report


def assert_conforms(
    trace: Trace | str,
    spec: str | Path,
    *,
    model: str | None = None,
    root: str | Path | None = None,
    spock_bin: str | Path | None = None,
    max_states: int | None = None,
    timeout: float = 30.0,
    partial: bool = False,
    fields: bool = True,
    actions: bool = True,
    require_all_actions: bool | None = None,
    require_actions: Sequence[str] = (),
    require_all_fields: bool | None = None,
    require_fields: Sequence[str] = (),
    max_stutters: int | None = None,
    coverage: CoverageTracker | None = None,
    daemon: bool | None = None,
    socket: str | Path | None = None,
) -> TraceReport:
    """Assert that `trace` conforms to `spec`, raising SpockConformanceError on failure.

    Strict coverage defaults (`require_all_actions=True`, `require_all_fields=True`,
    `max_stutters=0`) are enforced automatically unless `partial=True`,
    `fields=False`, `actions=False`, or explicit overrides are supplied.

    CLI/spec/infrastructure errors (exit 150, `outcome.kind == "error"`) raise
    `SpockProtocolError` rather than `SpockConformanceError`.
    """
    __tracebackhide__ = True
    eff_actions, eff_fields, eff_stutters = resolve_strict_coverage(
        partial=partial,
        fields=fields,
        actions=actions,
        require_all_actions=require_all_actions,
        require_all_fields=require_all_fields,
        max_stutters=max_stutters,
    )
    report = check_trace(
        trace,
        spec,
        model=model,
        root=root,
        spock_bin=spock_bin,
        max_states=max_states,
        timeout=timeout,
        require_all_actions=eff_actions,
        require_actions=require_actions,
        require_all_fields=eff_fields,
        require_fields=require_fields,
        max_stutters=eff_stutters,
        coverage=coverage,
        daemon=daemon,
        socket=socket,
    )
    if not report.matches:
        if report.kind == "error":
            raise SpockProtocolError(report.summary(), exit_code=report.exit_code)
        raise SpockConformanceError(report)
    return report
