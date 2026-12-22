"""Thread-safe suite-level trace coverage accumulation and gate evaluation."""

from __future__ import annotations

import threading
from collections.abc import Sequence
from dataclasses import dataclass
from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from .runner import TraceReport


def _action_matched(observed: set[str], wanted: str) -> bool:
    if wanted in observed:
        return True
    suffix = f"::{wanted}"
    return any(name.endswith(suffix) for name in observed)


def _field_matched(observed: set[str], spec_fields: set[str], wanted: str) -> bool:
    if wanted in observed:
        return True
    prefix = f"{wanted}."
    leaves = [f for f in spec_fields if f.startswith(prefix)]
    return bool(leaves) and all(leaf in observed for leaf in leaves)


@dataclass(frozen=True)
class CoverageResult:
    ok: bool
    missing_actions: tuple[str, ...]
    missing_fields: tuple[str, ...]
    stutters: int
    message: str


class CoverageTracker:
    """Thread-safe accumulator of exercised actions, observed fields, and stutters."""

    def __init__(self) -> None:
        self._lock = threading.Lock()
        self.traces = 0
        self.lines = 0
        self.stutters = 0
        self.actions: set[str] = set()
        self.leaf_actions: set[str] = set()
        self.fields: set[str] = set()
        self.spec_fields: set[str] = set()

    def record(self, report: TraceReport) -> None:
        with self._lock:
            self.traces += 1
            self.lines += report.states
            cov = report.coverage
            if cov is None:
                return
            self.stutters += cov.stutters
            self.actions.update(cov.actions)
            self.leaf_actions.update(cov.leaf_actions)
            self.fields.update(cov.observed_fields)
            self.spec_fields.update(cov.spec_fields)

    def check(
        self,
        *,
        require_all_actions: bool = False,
        require_actions: Sequence[str] = (),
        require_all_fields: bool = False,
        require_fields: Sequence[str] = (),
        max_stutters: int | None = None,
    ) -> CoverageResult:
        with self._lock:
            traces = self.traces
            actions = set(self.actions)
            leaf_actions = set(self.leaf_actions)
            fields = set(self.fields)
            spec_fields = set(self.spec_fields)
            stutters = self.stutters

        if traces == 0 and (
            require_all_actions
            or require_all_fields
            or require_actions
            or require_fields
        ):
            return CoverageResult(
                ok=False,
                missing_actions=tuple(sorted(set(require_actions))),
                missing_fields=tuple(sorted(set(require_fields))),
                stutters=stutters,
                message="spock coverage failed: no traces recorded",
            )

        missing_actions: set[str] = set()
        if require_all_actions:
            missing_actions.update(leaf_actions - actions)
        for wanted in require_actions:
            if not _action_matched(actions, wanted):
                missing_actions.add(wanted)

        missing_fields: set[str] = set()
        if require_all_fields:
            missing_fields.update(spec_fields - fields)
        for wanted in require_fields:
            if not _field_matched(fields, spec_fields, wanted):
                missing_fields.add(wanted)

        sorted_actions = tuple(sorted(missing_actions))
        sorted_fields = tuple(sorted(missing_fields))
        problems: list[str] = []
        if sorted_actions:
            problems.append(f"missing actions: {', '.join(sorted_actions)}")
        if sorted_fields:
            problems.append(f"missing fields: {', '.join(sorted_fields)}")
        if max_stutters is not None and stutters > max_stutters:
            problems.append(f"stutters {stutters} exceeded max_stutters {max_stutters}")

        if not problems:
            return CoverageResult(
                ok=True,
                missing_actions=(),
                missing_fields=(),
                stutters=stutters,
                message=(
                    f"spock coverage ok ({len(actions)}/{len(leaf_actions)} actions, "
                    f"{len(fields)}/{len(spec_fields)} fields, {stutters} stutters)"
                ),
            )
        return CoverageResult(
            ok=False,
            missing_actions=sorted_actions,
            missing_fields=sorted_fields,
            stutters=stutters,
            message=f"spock coverage failed: {'; '.join(problems)}",
        )

    def assert_coverage(
        self,
        *,
        require_all_actions: bool = False,
        require_actions: Sequence[str] = (),
        require_all_fields: bool = False,
        require_fields: Sequence[str] = (),
        max_stutters: int | None = None,
    ) -> None:
        result = self.check(
            require_all_actions=require_all_actions,
            require_actions=require_actions,
            require_all_fields=require_all_fields,
            require_fields=require_fields,
            max_stutters=max_stutters,
        )
        if not result.ok:
            raise AssertionError(result.message)

    def reset(self) -> None:
        with self._lock:
            self.traces = 0
            self.lines = 0
            self.stutters = 0
            self.actions.clear()
            self.leaf_actions.clear()
            self.fields.clear()
            self.spec_fields.clear()
