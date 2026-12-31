import json
from pathlib import Path
import tempfile
import unittest

from corpus import REVISION
from regressions import compare, read_run


def row(status, **overrides):
    result = dict(id="model", expected="Invariant", expected_target="Safe",
                  ref_distinct=3, ref_generated=5, ref_depth=2,
                  migrate=int(status == "import"), status=status)
    return result | overrides


class RegressionTests(unittest.TestCase):
    def test_gains_cannot_hide_losses_or_weaker_evidence(self):
        before = {"one": row("import"), "two": row("early-failure"),
                  "three": row("failure-counts"), "four": row("failure-target")}
        after = {"one": row("failure-counts"), "two": row("import"),
                 "three": row("failure-target"), "four": row("target-review")}
        gained, lost = compare(before, after)
        self.assertEqual(gained, 1)
        self.assertEqual([name for name, _, _ in lost], ["two", "three", "four"])

    def test_diagnostics_are_only_a_loss_after_a_successful_import(self):
        before = {"a": row("import"), "b": row("early-failure")}
        after = {"a": row("diagnostics"), "b": row("diagnostics")}
        self.assertEqual(compare(before, after), (1, [("b", "early-failure", "diagnostics")]))

    def test_negative_may_move_between_rejection_stages(self):
        old = {"bad": row("negative-check", expected="Error")}
        for status, count in [("negative-import", 0), ("unexpected-accept", 1), ("incomplete", 1)]:
            gained, lost = compare(old, {"bad": row(status, expected="Error", migrate=1)})
            self.assertEqual((gained, len(lost)), (0, count))

    def test_require_same_references_and_inputs(self):
        a = {"one": row("failure-counts")}
        for b in [{}, {"one": row("failure-counts", ref_depth=3)}]:
            with self.assertRaises(ValueError):
                compare(a, b)

    def test_duplicate_and_partial_runs_are_invalid(self):
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            meta = dict(revision=REVISION, pairs=2)
            (directory / "run.json").write_text(json.dumps(meta))
            for count in (0, 1, 2):
                (directory / "results.jsonl").write_text('{"pair":"same"}\n' * count)
                with self.assertRaises(ValueError):
                    read_run(directory)
