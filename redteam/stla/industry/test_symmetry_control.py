"""A symmetry directive alone cannot authenticate a concrete counterexample."""
import unittest
from unittest.mock import patch

from controls import _unreduced, symmetry_control
from test_compare_industry import CONFIG, SOURCE, TRACE, failure


class SymmetryControl(unittest.TestCase):
    def test_only_one_complete_directive(self):
        self.assertEqual(_unreduced(CONFIG + "SYMMETRY Servers\n"), CONFIG + "\n")
        for cfg in ("", "SYMMETRY", "\\* SYMMETRY S", "SYMMETRY S\nSYMMETRY T",
                    "SYMMETRY S\nALIAS A", "SYMMETRY S\nCONSTANT X <- Y",
                    "SYMMETRY S\nVIEW V", 'CONSTANT x = "SYMMETRY S"', "SYMMETRY S X"):
            self.assertIsNone(_unreduced(CONFIG + cfg), cfg)

    def test_requires_both_traces_and_the_unreduced_counts(self):
        ref = TRACE.replace("Invariant NoLateCAS is violated", "Deadlock reached")
        reduced = ref.replace("5 distinct", "4 distinct")
        check = failure(outcome={"kind": "deadlock"})
        model = dict(code=SOURCE, migration="", source="", config=CONFIG + "SYMMETRY Servers")

        def ok(original=reduced, control=ref, code=SOURCE, notes=""):
            with patch("controls._stage"), patch("controls.execute", return_value=(0, 0, notes, code)):
                return symmetry_control(None, None, None, 5, original, check, model, captured=control)

        self.assertTrue(ok())
        self.assertFalse(ok(code=SOURCE + "\n"))
        self.assertFalse(ok(notes="diagnostics: missing"))
        self.assertFalse(ok(control=reduced))
        self.assertFalse(ok(control=ref.replace("7 states", "8 states")))
        self.assertFalse(ok(control=ref.replace("is 3.", "is 4.")))
        for bad in (ref.replace("delta = 0", "delta = 1"), "Warning: bad\n" + ref,
                    ref.replace("Deadlock reached", "Invariant NoLateCAS is violated")):
            self.assertFalse(ok(original=bad))
            self.assertFalse(ok(control=bad))
