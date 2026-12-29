"""A shared error code is insufficient evidence of a temporal counterexample."""
import unittest

if __package__:
    from .compare import classify
    from .test_compare_industry import SOURCE, TRACE, failure
else:
    from compare import classify
    from test_compare_industry import SOURCE, TRACE, failure


CONFIG = "SPECIFICATION Spec\nPROPERTIES NoLateCAS\n"
CODE = SOURCE.replace("invariants =", "properties =")
ACTION = TRACE.replace("Invariant NoLateCAS", "Action property NoLateCAS")
PROP = TRACE.replace(
    "Invariant NoLateCAS is violated.\nError: The behavior up to this point is:\n",
    "Temporal property NoLateCAS was violated.\n\nError: The following behavior constitutes a counter-example:\n\n",
).replace("1 states left", "0 states left").replace(
    "7 states generated",
    "State 4: Stuttering\nFinished checking temporal properties in 00s at 2026-12-28 12:00:00\n"
    "7 states generated",
)
LOOP = PROP.replace("State 4: Stuttering", "Back to state 2: <Tick line 4, col 2 to line 4, col 9 of module Toy>\n")
EDGE = {"action": "State::tick", "args": []}


class TemporalWitnessTests(unittest.TestCase):
    def check(self, ref, *, code=CODE, config=CONFIG, expected=False, kind="property", **fields):
        outcome = {"kind": kind, "name": "State::no_late_cas"}
        row = classify(13, ref, 13, failure(outcome=outcome, **fields), code=code, config=config)
        self.assertEqual(row["status"], "witness-match" if expected else "same-failure-class-review", row)
        self.assertFalse(row["eligible"])

    def test_distinguish_action_properties_from_invariants_and_temporal_properties(self):
        step = CODE.replace("properties", "step_properties")
        self.check(ACTION, code=step, kind="step_property", expected=True)
        self.check(ACTION, code=step, kind="step_property", back_to=0)
        self.check(ACTION, kind="step_property")
        self.check(ACTION, code=step, kind="property")
        self.check(TRACE, code=step, kind="step_property")
        self.check(ACTION.replace("delta = 0", "delta = 4"), code=step, kind="step_property")
        self.check(ACTION, code=step, kind="step_property", config="INVARIANT NoLateCAS")

    def test_require_matching_stutter_and_completed_graph(self):
        self.check(PROP, back_to=2, expected=True)
        self.check(PROP, back_to=1)
        self.check(PROP, back_to=2, back_step=None)
        self.check(PROP, back_to=2, back_step=EDGE)
        self.check(PROP, back_to=2, depth=2)
        self.check(PROP, back_to=2, generated=8)
        self.check(PROP, back_to=2, distinct=6)
        self.check(PROP, back_to=2, code=SOURCE)
        self.check(PROP, back_to=2, config="INVARIANT NoLateCAS")
        for old, new in (
            ("0 states left", "2 states left"),
            ("State 4:", "State 3:"),
            ("Stuttering", "Stuttering\nWarning: absent fairness"),
            ("Stuttering", "Stuttering\nState 5: Stuttering"),
            ("Finished checking", "skip checking"),
            ("delta = 0", "delta = 1"),
            ("property NoLateCAS", "property Late"),
        ):
            self.check(PROP.replace(old, new), back_to=2)

    def test_loop_index_and_exact_closing_action_are_required(self):
        self.check(LOOP, back_to=1, back_step=EDGE, expected=True)
        self.check(LOOP, back_to=1)
        self.check(LOOP, back_to=1, back_step=EDGE | {"args": [False]})
        self.check(LOOP, back_to=1, back_step=EDGE | {"action": "State::other"})
        self.check(LOOP, back_to=True, back_step=EDGE)
        self.check(LOOP, back_to=2, back_step=EDGE)
        self.check(LOOP.replace("state 2", "state 0"), back_to=-1, back_step=EDGE)
        self.check(LOOP.replace("state 2", "state 4"), back_to=3, back_step=EDGE)
        self.check(LOOP.replace("<Tick", "<Tick(1)"), back_to=1, back_step=EDGE)
