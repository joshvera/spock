import json
import unittest

from corpus import merge_suites
from grade import classify


def result(expected="Proved", detail="", rc=0, kind="ok", name=None, **kwargs):
    oracle = dict(verdict=expected, detail=detail, distinct_states=3, transitions=4, depth=2)
    row = dict(version=1, model="probe", outcome=dict(kind=kind, name=name),
               distinct=3, generated=4, depth=2, trace=[], unchecked=[])
    row.update(kwargs)
    return classify(oracle, 0, "", "struct State {}", rc, json.dumps(row))["status"]


class InventoryTests(unittest.TestCase):
    def test_deduplicate_across_suites_only_when_both_paths_agree(self):
        inputs = {"id": ("a.tla", "a.cfg")}
        cases, membership = merge_suites({"first": inputs, "second": inputs})
        self.assertEqual(cases, inputs)
        self.assertEqual(membership, {"id": ["first", "second"]})
        for other in ({"id": ("b.tla", "a.cfg")}, {"id": ("a.tla", "b.cfg")},
                      {"other": ("a.tla", "a.cfg")}):
            with self.assertRaises(ValueError):
                merge_suites({"first": inputs, "second": other})


class AgreementTests(unittest.TestCase):
    def test_clean_requires_complete_counts(self):
        self.assertEqual(result(), "clean-counts")
        for key in ("distinct", "depth", "generated"):
            self.assertEqual(result(**{key: 19}), "different-counts")
        self.assertEqual(result(distinct=0), "incomplete")
        self.assertEqual(result(depth=True), "incomplete")
        self.assertEqual(result(unchecked=["Fair"]), "incomplete")
        self.assertEqual(result(rc=1), "incomplete")
        self.assertEqual(result(trace=[{}]), "incomplete")

    def test_only_the_named_failure_counts(self):
        def check(name="State::no_loss", **edits):
            state = dict(trace=[dict(state={"x": 2})])
            state.update(edits)
            return result("Invariant", "NoLoss", 12, "invariant", name, **state)

        self.assertEqual(check(), "failure-counts")
        self.assertEqual(check(generated=1), "failure-target")
        self.assertEqual(check(unchecked=["Fair"]), "early-failure")
        self.assertEqual(check("State::other"), "target-review")
        self.assertEqual(check("State.x: 1..2"), "target-review")
        self.assertEqual(check(trace=[]), "incomplete")
        self.assertEqual(result("Invariant", "NoLoss"), "different-verdict")

    def test_do_not_confuse_action_and_temporal_failures(self):
        args = ("Temporal", "Eventually", 13)
        trace = [dict(state={"x": 2})]
        self.assertEqual(result(*args, "step_property", "State::eventually", trace=trace),
                         "different-verdict")
        self.assertEqual(result(*args, "property", "State::eventually", trace=trace),
                         "failure-counts")

    def test_timeout_panic_and_memory_stops_do_not_satisfy_a_negative(self):
        neg = dict(verdict="Error", detail="", distinct_states=0, transitions=0, depth=0)
        self.assertEqual(result("Error"), "unexpected-accept")
        self.assertEqual(classify(neg, 1, "error: syntax error", None)["status"], "negative-import")
        for rc, msg in [(124, "timeout"), (-9, ""), (1, "panicked at source"),
                        (1, "error: failed to read file")]:
            self.assertEqual(classify(neg, rc, msg, None)["status"], "incomplete")
        for msg in ("Out of available memory", "recursion deeper than 1000", ""):
            self.assertEqual(result("Error", rc=150, outcome=dict(kind="error", message=msg)),
                             "incomplete")
        self.assertEqual(result("Error", rc=150, outcome=dict(kind="error", message="empty set")),
                         "negative-check")

    def test_notes_are_distinct_from_ambiguous_output(self):
        oracle = dict(verdict="Proved", detail="", distinct_states=1, transitions=2, depth=1)
        row = json.dumps(dict(version=1, model="probe", outcome=dict(kind="ok"), distinct=1,
                              generated=2, depth=1, trace=[], unchecked=[]))
        for output in (row + "\n" + row, "", "invalid\n" + row):
            self.assertEqual(classify(oracle, 0, "", "code", 0, output)["status"], "incomplete")
        notes = '{"kind":"note"}\n' + row
        self.assertEqual(classify(oracle, 0, "", "code", 0, notes)["status"], "clean-counts")
        self.assertEqual(classify(oracle, 0, "diagnostics:", "code", 0, notes)["status"],
                         "diagnostics")
