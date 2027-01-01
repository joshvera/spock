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

    def test_disabled_symmetry_requires_both_concrete_invariant_witnesses(self):
        notice = ("diagnostics:\n  - SYMMETRY Servers disabled: shared model-value type "
                  "includes fixed atoms, exploring unreduced states\n")
        reduced = TRACE.replace("5 distinct", "4 distinct")
        config = CONFIG + "SYMMETRY Servers\n"

        def ok(original=reduced, control=TRACE, message=notice, notes="", code=SOURCE):
            model = dict(config=config, source="", code=SOURCE, migration=message)
            with patch("controls._stage"), patch("controls.execute", return_value=(0, 0, notes, code)):
                return symmetry_control(None, None, None, 5, original, failure(), model,
                                        captured=control, expected=12)

        self.assertTrue(ok())
        self.assertFalse(ok(message=notice.replace("Servers", "Nodes")))
        self.assertFalse(ok(message=notice + "  - missing predicate\n"))
        self.assertFalse(ok(message=notice + notice))
        self.assertFalse(ok(notes=notice))
        self.assertFalse(ok(control=reduced))
        self.assertFalse(ok(code=SOURCE + "\n"))
        for bad in (TRACE.replace("delta = 0", "delta = 1"), "Warning: bad\n" + TRACE,
                    TRACE.replace("NoLateCAS", "Other")):
            self.assertFalse(ok(original=bad))
            self.assertFalse(ok(control=bad))

    def test_unsupported_symmetry_notice_and_rejects_both_notices(self):
        first = ("diagnostics:\n  - SYMMETRY Servers disabled: shared model-value type "
                 "includes fixed atoms, exploring unreduced states\n")
        second = ("diagnostics:\n  - SYMMETRY Servers disabled: expression is outside "
                  "supported whole-set permutations, exploring unreduced states\n")
        both = (
            "diagnostics:\n"
            "  - SYMMETRY Servers disabled: shared model-value type includes fixed atoms, "
            "exploring unreduced states\n"
            "  - SYMMETRY Servers disabled: expression is outside supported whole-set "
            "permutations, exploring unreduced states\n"
        )
        reduced = TRACE.replace("5 distinct", "4 distinct")
        config = CONFIG + "SYMMETRY Servers\n"

        def ok(message=second, notes=""):
            model = dict(config=config, source="", code=SOURCE, migration=message)
            with patch("controls._stage"), patch("controls.execute", return_value=(0, 0, notes, SOURCE)):
                return symmetry_control(None, None, None, 5, reduced, failure(), model,
                                        captured=TRACE, expected=12)

        self.assertTrue(ok(message=second))
        self.assertFalse(ok(message=second.replace("Servers", "Nodes")))
        self.assertFalse(ok(message=second + second))
        self.assertFalse(ok(message=first + second))
        self.assertFalse(ok(message=both))
        self.assertFalse(ok(notes=second))
