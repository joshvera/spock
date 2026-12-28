"""Test verdict grading with synthetic reports. Run with python3 redteam/test_fuzztla.py."""
import argparse
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from engine import fuzztla


class VerdictTests(unittest.TestCase):
    def grade(self, *, reference=0, kind="ok", rc=0, name=None, trace=False, **changes):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            case = root / "test.yaml"
            case.write_text(f"module: M\nconfig: M.cfg\nexit: {{tlc: {reference}, x: 1}}\n")
            (root / "M.cfg").write_text("SPECIFICATION Spec\nINVARIANT Inv\n")
            (root / "M.tla").write_text("---- MODULE M ----\n====")
            migration = dict(code="model m {\n    invariants = [State::inv];\n}", diagnostics=[],
                             typecheck_errors=[])
            report = dict(model="m", outcome=dict(kind=kind, name=name), unchecked=[], distinct=1,
                          trace=[{"state": {"x": 0}}] if trace else [])
            for key, value in changes.items():
                (migration if key in migration else report)[key] = value
            args = argparse.Namespace(spock="spock", no_opt=False)
            with patch.object(fuzztla, "invoke", side_effect=[(0, migration), (rc, report)]):
                return fuzztla.screen(args, case, root, {})

    def test_grade_distinguishes_polarity_from_class(self):
        violation = dict(kind="invariant", rc=12, name="State::inv", trace=True)
        self.assertEqual(self.grade(), "same")
        self.assertEqual(self.grade(reference=12), "disagreement")
        self.assertEqual(self.grade(**violation), "disagreement")
        self.assertEqual(self.grade(reference=12, **violation), "same")
        self.assertEqual(self.grade(reference=13, **violation), "different-violation-class")

    def test_missing_evidence_is_never_agreement(self):
        for change in [dict(reference=75), dict(diagnostics=["omitted"]),
                       dict(code="model m {\n    invariants = [State::other];\n}"),
                       dict(code="model m {\n    properties = [State::inv];\n}"),
                       dict(code="/* TODO */"), dict(unchecked=["Inv"]), dict(distinct=0),
                       dict(rc=12), dict(kind="invariant", rc=12, name="State::inv"),
                       dict(kind="invariant", rc=12, name="State::other", trace=True),
                       dict(kind="property", rc=13, name="State::inv", trace=True)]:
            with self.subTest(change=change), self.assertRaises(fuzztla.Unscored):
                self.grade(**change)


if __name__ == "__main__":
    unittest.main()
