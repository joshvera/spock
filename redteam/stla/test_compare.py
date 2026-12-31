"""Regression tests for coverage accounting. No external tools needed."""

import json
import tempfile
import unittest
from pathlib import Path

from compare import classify, summarize
from run import discover


class VerdictTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.reference = (
            "Model checking completed. No error has been found.\n"
            "3 states generated, 2 distinct states found, 0 states left on queue.\n"
            "The depth of the complete state graph search is 2.\n"
            "Finished in 00s at (2026-12-28 10:00:00)\n"
        )
        (self.root / "stla.log").write_text(self.reference)
        (self.root / "migrate.log").write_text("")
        (self.root / "probe.spock").write_text("model probe {}")
        self.row = {"id": "pair", "migrate": 0, "stla": 0, "check": 0}

    def verdict(self, **changes):
        report = {
            "version": 1,
            "model": "probe",
            "trace": [],
            "expected": "ok",
            "expectation_matched": True,
            "outcome": {"kind": "ok"},
            "distinct": 2,
            "generated": 3,
            "depth": 2,
            "unchecked": [],
            "passed": True,
            **changes,
        }
        (self.root / "check.log").write_text(json.dumps(report))
        return classify(self.row.copy(), self.root)

    def test_clean_requires_complete_counts_and_verdict(self):
        self.assertEqual(self.verdict(), "clean-match")
        self.assertEqual(self.verdict(unchecked=["live"]), "unchecked")
        self.assertEqual(self.verdict(distinct=1), "distinct-difference")
        self.assertEqual(self.verdict(depth=1), "depth-difference")
        self.assertEqual(self.verdict(generated=5), "generated-difference")
        (self.root / "migrate.log").write_text("diagnostics: defaulted")
        self.assertEqual(self.verdict(), "warnings-review")

    def test_errors_are_not_confirmations(self):
        self.row["stla"] = 75
        self.assertEqual(self.verdict(), "unexpected-success")
        self.row["stla"] = 12
        self.assertEqual(self.verdict(), "unexpected-success")
        self.row["check"] = 12
        self.assertEqual(self.verdict(outcome={"kind": "invariant"}), "missing-witness")
        self.assertEqual(
            self.verdict(outcome={"kind": "invariant"}, trace=[{}]),
            "same-failure-class-review",
        )
        self.row["stla"] = 124
        self.assertEqual(self.verdict(), "reference-incomplete")

    def test_witness_checks_obligation_and_all_state_values(self):
        (self.root / "input.cfg").write_text("INIT Init\nNEXT Next\nINVARIANT Safe\n")
        (self.root / "input.tla").write_text(
            "---- MODULE M ----\nVARIABLE x\nInit == x = 0\nNext == x' = 1\nSafe == x = 0\n====\n"
        )
        (self.root / "probe.spock").write_text(
            "struct State { x: Int, }\nimpl State {\n    action next(self) -> State { State { x: 1 } }\n}\nmodel probe { invariants = [State::safe]; }\n"
        )
        (self.root / "stla.log").write_text(
            "Error: Invariant Safe is violated.\nError: The behavior up to this point is:\n"
            "State 1: <Initial predicate>\nx = 0\n\n"
            "State 2: <Next line 4, col 9 to line 4, col 14 of module M>\nx = 1\n\n"
            "2 states generated, 2 distinct states found, 0 states left on queue.\n"
            "The depth of the complete state graph search is 2.\n"
            "Finished in 00s at (2026-12-28 10:00:00)\n"
        )
        self.row.update(stla=12, check=12)
        trace = [
            dict(action=None, args=[], state={"x": 0}),
            dict(action="State::next", args=[], state={"x": 1}),
        ]

        def check(name="State::safe"):
            return self.verdict(
                outcome=dict(kind="invariant", name=name), passed=False,
                expectation_matched=False, trace=trace, generated=2,
            )

        self.assertEqual(check(), "witness-match")
        self.assertEqual(check("State::other"), "same-failure-class-review")
        trace[1]["state"]["x"] = True
        self.assertEqual(check(), "same-failure-class-review")
        trace[1]["state"]["x"] = 1
        (self.root / "input.cfg").unlink()
        self.assertEqual(check(), "same-failure-class-review")

    def test_incomplete_reports_are_not_successes(self):
        self.assertEqual(self.verdict(version=2), "invalid-report")
        self.assertEqual(self.verdict(depth=True), "invalid-report")
        self.assertEqual(self.verdict(trace=[{}]), "incomplete")
        self.assertEqual(self.verdict(expected="invariant"), "incomplete")
        (self.root / "stla.log").write_text(self.reference + self.reference)
        self.assertEqual(self.verdict(), "reference-incomplete")

    def test_missing_duplicate_and_excluded_cases(self):
        (self.root / "manifest.json").write_text(json.dumps({"ids": ["one", "two"]}))
        output = self.root / "runs.jsonl"
        line = json.dumps({"id": "one", "excluded": "external tool"}) + "\n"
        for text in ["", line, line + line]:
            output.write_text(text)
            with self.assertRaises(ValueError):
                summarize(self.root)
        output.write_text(line + line.replace("one", "two"))
        self.assertEqual(summarize(self.root), {"excluded": 2})

    def test_missing_sibling_is_reported(self):
        src = self.root / "tests"
        src.mkdir()
        (src / "Lost.cfg").touch()
        self.assertEqual(next(discover(self.root))["excluded"], "missing-module")
