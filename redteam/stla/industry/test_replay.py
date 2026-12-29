import json
import unittest

from compare import classify
from replay import confirmed, projection

TRACE = r"""Error: Invariant Safe is violated.
Error: The behavior up to this point is:
State 1: <Initial predicate>
/\ x = 0
/\ input = [model |-> "left", enabled |-> TRUE]

State 2: <Advance line 6, col 2 to line 6, col 42 of module Test>
/\ x = 1
/\ input = [model |-> "left", enabled |-> TRUE]

2 states generated, 2 distinct states found, 0 states left on queue.
The depth of the complete state graph search is 2.
Finished in 00s at (2026-12-28 10:00:00)
"""
MODEL = dict(config="INIT Init\nNEXT Next\nINVARIANT Safe\n", code="""
struct State { x: Int, input: Input, }
struct Input { mdl: String, enabled: Bool, }
impl State {
    action advance(self) -> State { self }
}
model probe { invariants = [State::safe]; }
""")
LOG = json.dumps(dict(
    version=1, model="probe", unchecked=[], passed=False, expected="ok", expectation_matched=False,
    outcome=dict(kind="invariant", name="State::safe"), generated=2, distinct=2, depth=2,
    trace=[dict(action="State::advance" if n else None, args=[],
                state=dict(x=n, input=dict(mdl="right", enabled=True))) for n in (0, 1)],
))


class WitnessReplay(unittest.TestCase):
    def test_only_identical_invariant_witnesses_can_be_replayed(self):
        original = classify(12, TRACE, 12, LOG, **MODEL)
        self.assertEqual(original["witness_review"], "state-value")
        predicate = projection(original, LOG, TRACE)
        self.assertIn('model |-> "right"', predicate)
        alternate = TRACE.replace('"left"', '"right"')
        self.assertTrue(confirmed(original, 12, alternate, 12, LOG, **MODEL))
        for text in [TRACE, alternate.replace("x = 0", "x = 1"),
                     alternate.replace("Safe", "Other"), alternate + "\nWarning: incomplete"]:
            self.assertFalse(confirmed(original, 12, text, 12, LOG, **MODEL))
        for rc in [0, 11, 13, 124]:
            self.assertFalse(confirmed(original, rc, alternate, 12, LOG, **MODEL))
        for change in [dict(kind="deadlock"), dict(target_match=False),
                       dict(status="unchecked"), dict(witness_review="configuration")]:
            self.assertIsNone(projection(original | change, LOG, TRACE))
            self.assertFalse(confirmed(original | change, 12, alternate, 12, LOG, **MODEL))
        self.assertFalse(original["eligible"])

    def test_untrusted_strings_are_not_inserted_into_the_module(self):
        original = classify(12, TRACE, 12, LOG, **MODEL)
        malicious = LOG.replace("right", "unexpected ==== code")
        self.assertNotIn("unexpected", projection(original, malicious, TRACE))
