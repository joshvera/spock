"""Pytest plugin: one attempt's observations, checked by the `spock trace` CLI.

This is not a checker. It records what the implementation returns, sends those
bytes to the configured binary, and parses the report only far enough to tell a
finite match from a rejection or a broken invocation.
"""

from __future__ import annotations

import copy
import json
import os
import subprocess
from collections.abc import Mapping, Sequence
from dataclasses import dataclass
from pathlib import Path
from types import MappingProxyType

import pytest

SPEC = Path(__file__).resolve().parent / "stock_ledger.spock"

# Exit status paired with outcome.kind on the 0.13.0 binary. 0, 12, 14 and 150
# were observed. 13 and 16 are the status the CLI help names for those kinds.
_EXIT_KIND = {
    0: "matches",
    12: "invariant",
    13: "step_property",
    14: "diverges",
    16: "coverage",
    150: "error",
}


class AttemptClosed(Exception):
    """A sealed attempt refused another observation."""


class TraceProtocolError(Exception):
    """The CLI did not return a readable version-1 report. Not a model verdict."""


@dataclass(frozen=True)
class FiniteMatch:
    """This finite trace matched. Not an all-runs or liveness proof."""

    model: str
    states: int
    matched: int


@dataclass(frozen=True)
class RejectedTrace:
    """The CLI rejected the trace. `expect` does not turn this into a match."""

    model: str
    exit_code: int
    outcome_kind: str
    line: int | None
    property_name: str | None
    states: int
    matched: int


TraceVerdict = FiniteMatch | RejectedTrace


class TraceAssertionError(AssertionError):
    def __init__(self, verdict: RejectedTrace) -> None:
        self.verdict = verdict
        super().__init__(
            f"spock trace: exit {verdict.exit_code}, {verdict.outcome_kind}, "
            f"line {verdict.line}, model {verdict.model}"
        )


class Attempt:
    """Observations of one run. Not shared with any other attempt."""

    def __init__(self) -> None:
        self._records: list[dict[str, object]] = []
        self._sealed = False

    def initial(self, state: Mapping[str, object]) -> None:
        """Record the first observed state. Later steps cannot replace it."""

        if self._records:
            raise RuntimeError("initial observation must be the first record")
        self._append({"state": _snapshot(state)})

    def step(self, action: str, state: Mapping[str, object], args: Sequence[object] = ()) -> None:
        """Record one post-state, already read from the implementation."""

        if not self._records:
            raise RuntimeError("step requires an initial observation")
        if not isinstance(action, str) or action == "" or action.startswith("-"):
            raise ValueError(f"action must be a non-empty name: {action!r}")
        self._append(
            {
                "action": action,
                "args": _snapshot_list(args),
                "state": _snapshot(state),
            }
        )

    def ndjson(self) -> str:
        """Seal and return the trace bytes. Sealing is one-way."""

        self._sealed = True
        if not self._records:
            return ""
        return "".join(json.dumps(record, allow_nan=False, separators=(",", ":")) + "\n" for record in self._records)

    def records(self) -> tuple[Mapping[str, object], ...]:
        """A copy of the records so far. Does not seal the attempt."""

        return tuple(copy.deepcopy(record) for record in self._records)

    def final_state(self) -> Mapping[str, object]:
        if not self._records:
            raise RuntimeError("attempt has no observations")
        state = self._records[-1]["state"]
        if not isinstance(state, dict):
            raise RuntimeError("recorded state is not an object")
        return copy.deepcopy(state)

    def _append(self, record: dict[str, object]) -> None:
        if self._sealed:
            raise AttemptClosed("attempt is sealed")
        self._records.append(record)


@dataclass(frozen=True)
class TraceChecker:
    """How to ask the CLI. Holds no observations."""

    binary: Path
    spec: Path
    model: str
    env: Mapping[str, str]
    cwd: Path
    timeout_seconds: float = 15

    def attempt(self) -> Attempt:
        return Attempt()

    def assert_matches(self, attempt: Attempt) -> FiniteMatch:
        verdict = self.check(attempt)
        if isinstance(verdict, RejectedTrace):
            raise TraceAssertionError(verdict)
        return verdict

    def check(self, attempt: Attempt, model: str | None = None) -> TraceVerdict:
        chosen = _model_name(self.model if model is None else model)
        ndjson = attempt.ndjson()
        completed = _run(
            self.binary,
            self.spec,
            chosen,
            ndjson,
            self.env,
            self.cwd,
            self.timeout_seconds,
        )
        return _verdict(completed, chosen)


def pytest_addoption(parser: pytest.Parser) -> None:
    parser.addoption(
        "--spock-bin",
        default=os.environ.get("SPOCK_BIN"),
        help="Path to the spock binary from the matching checkout (or set SPOCK_BIN).",
    )


@pytest.fixture(scope="session")
def spock_trace(pytestconfig: pytest.Config, tmp_path_factory: pytest.TempPathFactory) -> TraceChecker:
    configured = pytestconfig.getoption("--spock-bin")
    if not configured:
        raise pytest.UsageError("Set SPOCK_BIN or pass --spock-bin with a matching spock binary")
    binary = Path(configured).expanduser().resolve()
    side = Path(os.environ.get("SPOCK_INTEGRATION_HOME", str(tmp_path_factory.mktemp("spock"))))
    env = _child_env(side)
    _require_binary(binary)
    if not SPEC.is_file():
        raise RuntimeError(f"missing fixture spec: {SPEC}")
    return TraceChecker(
        binary=binary,
        spec=SPEC,
        model="conserved",
        env=env,
        cwd=side / "tmp",
    )


def _require_binary(binary: Path) -> None:
    if not binary.is_file() or not os.access(binary, os.X_OK):
        raise RuntimeError(f"spock binary not found or not executable: {binary}")


def _child_env(side: Path) -> Mapping[str, str]:
    cache = side / "cache"
    config = side / "config"
    tmp = side / "tmp"
    home = config / "home"
    for path in (cache, cache / "spock", config, home, tmp):
        path.mkdir(parents=True, exist_ok=True)
    env = {
        "PATH": os.environ.get("PATH", "/usr/bin:/bin"),
        "HOME": str(home),
        "TMPDIR": str(tmp),
        "XDG_CACHE_HOME": str(cache),
        "XDG_CONFIG_HOME": str(config),
        "SPOCK_CACHE_DIR": str(cache / "spock"),
        "LANG": os.environ.get("LANG", "C.UTF-8"),
    }
    return MappingProxyType(env)


def _run(
    binary: Path,
    spec: Path,
    model: str,
    ndjson: str,
    env: Mapping[str, str],
    cwd: Path,
    timeout_seconds: float,
) -> subprocess.CompletedProcess[bytes]:
    # 0.13.0 `spock trace` rejects `--no-cache` (exit 2, no JSON). The flag is
    # not part of this subcommand. SPOCK_CACHE_DIR keeps any incidental cache
    # on this side.
    command = [str(binary), "trace", str(spec), "-", "--model", model, "--json"]
    try:
        return subprocess.run(
            command,
            input=ndjson.encode("utf-8"),
            capture_output=True,
            check=False,
            timeout=timeout_seconds,
            env=dict(env),
            cwd=cwd,
        )
    except subprocess.TimeoutExpired as err:
        raise TraceProtocolError(f"spock trace timed out after {timeout_seconds}s") from err


def _verdict(completed: subprocess.CompletedProcess[bytes], model: str) -> TraceVerdict:
    if completed.returncode is None or completed.returncode < 0:
        raise TraceProtocolError(f"spock trace did not exit: {completed.returncode}")
    document = _report_object(completed)
    kind = _outcome_kind(document)
    expected = _EXIT_KIND.get(completed.returncode)
    if expected != kind:
        raise TraceProtocolError(
            f"exit {completed.returncode} disagrees with outcome {kind!r}: {_stderr(completed)}"
        )
    if type(document.get("version")) is not int or document["version"] != 1:
        raise TraceProtocolError(f"trace report version is not 1: {document.get('version')!r}")
    if document.get("model") != model:
        raise TraceProtocolError(f"report model {document.get('model')!r} is not {model!r}")
    outcome = document["outcome"]
    if not isinstance(outcome, dict):
        raise TraceProtocolError("outcome is not an object")
    states = _count(document, "states")
    matched = _count(document, "matched")
    if matched > states:
        raise TraceProtocolError("matched count exceeds states")
    if kind == "matches":
        if states == 0 or matched != states:
            raise TraceProtocolError("match report does not cover the complete trace")
        return FiniteMatch(model=model, states=states, matched=matched)
    return RejectedTrace(
        model=model,
        exit_code=completed.returncode,
        outcome_kind=kind,
        line=_optional_int(outcome.get("line")),
        property_name=_optional_str(outcome.get("name")),
        states=states,
        matched=matched,
    )


def _report_object(completed: subprocess.CompletedProcess[bytes]) -> dict[str, object]:
    text = completed.stdout.decode("utf-8", errors="replace").strip()
    if text == "":
        raise TraceProtocolError(f"spock trace wrote no JSON (exit {completed.returncode}): {_stderr(completed)}")
    try:
        document = json.loads(text)
    except json.JSONDecodeError as err:
        raise TraceProtocolError(f"spock trace stdout is not JSON: {err}") from err
    if not isinstance(document, dict):
        raise TraceProtocolError("trace report is not a JSON object")
    return document


def _outcome_kind(document: Mapping[str, object]) -> str:
    outcome = document.get("outcome")
    if not isinstance(outcome, dict):
        raise TraceProtocolError("trace report has no outcome object")
    kind = outcome.get("kind")
    if not isinstance(kind, str) or kind == "":
        raise TraceProtocolError("trace report outcome.kind is missing")
    return kind


def _count(document: Mapping[str, object], key: str) -> int:
    value = document.get(key)
    if isinstance(value, bool) or not isinstance(value, int) or value < 0:
        raise TraceProtocolError(f"trace report {key} is not a count: {value!r}")
    return value


def _optional_int(value: object) -> int | None:
    if value is None:
        return None
    if isinstance(value, bool) or not isinstance(value, int):
        raise TraceProtocolError(f"outcome line is not an int: {value!r}")
    return value


def _optional_str(value: object) -> str | None:
    if value is None:
        return None
    if not isinstance(value, str):
        raise TraceProtocolError(f"outcome name is not a string: {value!r}")
    return value


def _stderr(completed: subprocess.CompletedProcess[bytes]) -> str:
    return completed.stderr.decode("utf-8", errors="replace").strip()


def _snapshot(state: Mapping[str, object]) -> dict[str, object]:
    if not isinstance(state, Mapping):
        raise TypeError("state must be a mapping read from the implementation")
    copied = copy.deepcopy(dict(state))
    json.dumps(copied, allow_nan=False)
    return copied


def _snapshot_list(args: Sequence[object]) -> list[object]:
    if isinstance(args, (str, bytes)) or not isinstance(args, Sequence):
        raise TypeError("args must be a sequence")
    copied = copy.deepcopy(list(args))
    json.dumps(copied, allow_nan=False)
    return copied


def _model_name(name: str) -> str:
    if not isinstance(name, str) or name == "" or name.startswith("-") or any(char.isspace() for char in name):
        raise ValueError(f"model name is not a single token: {name!r}")
    return name
