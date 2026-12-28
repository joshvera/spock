"""Witness eligibility for the FuzzTLA migration screen."""

import unittest

if __package__:
    from .fuzztla import Unscored, obligations, witness
else:
    from fuzztla import Unscored, obligations, witness


class PropertyWitness(unittest.TestCase):
    def test_lowered_safety_keeps_the_configured_property_name(self):
        required, temporal = obligations("PROPERTY Prop", "properties = [State::prop];")
        row = {}
        trace = [{"state": {"x": 0}}, {"state": {"x": 1}}]
        invariant = {"kind": "invariant", "name": "State::prop"}
        witness(required, temporal, invariant, trace, row)
        self.assertEqual(row, {"lowered_property": "State::prop"})
        with self.assertRaises(Unscored):
            witness(required, temporal, invariant, [], {})
        with self.assertRaises(Unscored):
            witness(required, temporal, dict(invariant, name="State::other"), trace, {})
        with self.assertRaises(Unscored):
            witness(required, temporal, invariant, None, {})

    def test_declarations_still_require_the_exact_role(self):
        with self.assertRaises(Unscored):
            obligations("PROPERTY Prop", "invariants = [State::prop];")
        with self.assertRaises(Unscored):
            obligations("INVARIANT Prop", "properties = [State::prop];")
        required, temporal = obligations("PROPERTY Prop", "step_properties = [State::prop];")
        with self.assertRaises(Unscored):
            witness(required, temporal, {"kind": "invariant", "name": "State::prop"},
                    [{"state": {"x": 0}}], {})


if __name__ == "__main__":
    unittest.main()
