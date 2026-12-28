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
        )
        (self.root / "stla.log").write_text(self.reference)
        (self.root / "migrate.log").write_text("")
        (self.root / "probe.spock").write_text("model probe {}")
        self.row = {"id": "pair", "migrate": 0, "stla": 0, "check": 0}

    def verdict(self, **changes):
        report = {
            "model": "probe",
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
