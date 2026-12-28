"""No checker binaries or network needed."""

import json
import unittest

if __package__:
    from .compare import classify
else:
    from compare import classify


REFERENCE = """Progress(2) at t: 3 states generated, 2 distinct states found, 0 states left on queue.
Model checking completed. No error has been found.
3,000 states generated, 2,000 distinct states found, 0 states left on queue.
The depth of the complete state graph search is 1,000.
Finished in 00s at (2026-12-28 10:00:00)
"""


def report(**fields):
    return json.dumps(
        dict(
            version=1,
            model="probe",
            outcome={"kind": "ok"},
            unchecked=[],
            trace=[],
            passed=True,
            expected="ok",
            expectation_matched=True,
            generated=3000,
            distinct=2000,
            depth=1000,
        )
        | fields
    )


class IndustryClassificationTests(unittest.TestCase):
    def assert_status(self, expected, *args, **kwargs):
        row = classify(*args, **kwargs)
        self.assertEqual(row["status"], expected, row)
        self.assertEqual(row["eligible"], expected == "clean-match")
        return row

    def test_success_requires_all_three_counts(self):
        row = self.assert_status("clean-match", 0, REFERENCE, 0, report())
        self.assertEqual(row["kind"], "ok")
        for field in ("generated", "distinct", "depth"):
            self.assertEqual(row[field], row["ref_" + field])
            self.assert_status(
                field + "-difference", 0, REFERENCE, 0, report(**{field: 2})
            )

    def test_success_message_is_not_enough(self):
        for text in (
            REFERENCE.split("3,000")[0],
            REFERENCE + REFERENCE,
            REFERENCE.replace("0 states left", "1 states left"),
            REFERENCE.replace("2,000", "2,0,0,0"),
            REFERENCE.replace("2,000", "1" * 4500),
            "Error: ran out of memory\n" + REFERENCE,
            "Error: invariant violation\n" + REFERENCE,
        ):
            self.assert_status("reference-incomplete", 0, text, 0, report())

    def test_limits_and_unchecked_obligations_never_count(self):
        for rc in (-9, 124):
            self.assert_status("reference-incomplete", rc, REFERENCE, 0, report())
            self.assert_status("check-incomplete", 0, REFERENCE, rc, report())
        limit = {"kind": "error", "message": "stopped after 200001 distinct states"}
        self.assert_status("check-incomplete", 0, REFERENCE, 150, report(outcome=limit))
        self.assert_status("unchecked", 0, REFERENCE, 0, report(unchecked=["P"]))
        self.assert_status(
            "evaluation-error-review", 75, "Error", 150, report(outcome={"kind": "error"})
        )
        for change in ({"passed": False}, {"expected": "deadlock"}, {"trace": [{}]}):
            self.assert_status("incomplete", 0, REFERENCE, 0, report(**change))

    def test_empty_graph_does_not_confirm_anything(self):
        empty = REFERENCE.replace("3,000", "0").replace("2,000", "0").replace("1,000", "0")
        self.assert_status("incomplete", 0, empty, 0, report(depth=0, generated=0, distinct=0))

    def test_ambiguous_or_invalid_reports_never_count(self):
        for text in (
            "",
            report() + "\n" + report(),
            report().replace('"version": 1', '"version": 0, "version": 1'),
            report(version=2),
            report(seconds=float("nan")),
            report(distinct=True),
            report(model="other"),
            report(outcome=None),
            report(outcome={"kind": []}),
        ):
            self.assert_status("invalid-report", 0, REFERENCE, 0, text)

    def test_failures_require_separate_witness_review(self):
        bad = report(outcome={"kind": "invariant", "name": "State::safe"}, trace=[{}])
        self.assert_status("unexpected-status", 0, REFERENCE, 0, bad)
        self.assert_status("unexpected-violation", 0, REFERENCE, 12, bad)
        self.assert_status("unexpected-success", 12, "Error", 0, report())
        self.assert_status("unexpected-success", 75, "Error", 0, report())
        self.assert_status("different-failure", 11, "Error", 12, bad)
        row = self.assert_status("same-failure-class-review", 12, "Error", 12, bad)
        self.assertEqual(row["target"], "State::safe")
        self.assert_status(
            "missing-witness", 11, "Error", 11, report(outcome={"kind": "deadlock"})
        )

    def test_warned_runs_keep_counts_but_cannot_win(self):
        self.assert_status("warnings-review", 0, "Warning: view\n" + REFERENCE, 0, report())
        row = self.assert_status(
            "warnings-review", 0, REFERENCE, 0, report(), migration="diagnostics: defaulted"
        )
        self.assertEqual(row["distinct"], 2000)
        self.assert_status("warnings-review", 0, REFERENCE, 0, report(), code="// TODO")


if __name__ == "__main__":
    unittest.main()
