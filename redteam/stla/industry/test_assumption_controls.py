"""Zero states do not excuse a missing, reordered or ignored assumption."""
import json
import unittest

from assumption_controls import mutations, verify
from compare import SUCCESS


class TestAssumptionControls(unittest.TestCase):
    def test_top_level_only_and_preserve_alignment(self):
        source = ("---- MODULE Example ----\nTHEOREM F == ASSUME NEW i PROVE i = i\n"
                  "ASSUME /\\ TRUE\n       /\\ TRUE\nASSUMPTION 2 = 2\n====\n")
        first, second = mutations(source, 2)
        self.assertEqual(first[0], 3)
        self.assertEqual(second[0], 5)
        self.assertIn("ASSUME ~(\n       /\\ TRUE\n       /\\ TRUE\n)", first[1])
        self.assertIn("ASSUMPTION ~(\n           2 = 2\n)", second[1])
        self.assertIn("ASSUMPTION 2 = 2", first[1])
        with self.assertRaises(ValueError):
            list(mutations(source, 1))
        with self.assertRaises(ValueError):
            list(mutations("====", 0))

    def test_control_requires_the_exact_failed_assumption(self):
        code = "    assumptions = [assumption_1, assumption_2];"
        text = ("Error: Assumption line 5, col 8 to line 7, col 1 of module Example is false.\n"
                "Finished in 00s at (2026-12-30 00:00:00)\n")
        report = dict(outcome={"kind": "assumption", "name": "assumption_2"},
                      generated=0, distinct=0, depth=0, trace=[], unchecked=[], passed=False)

        def check(log=text, result=report, model=code):
            verify("Example", 2, 2, 5, (10, log), "", model, (10, json.dumps(result)))

        check()
        for wrong in [text.replace("line 5", "line 3"), text.replace("Example", "Other"),
                      text + "Error: another failure\n", text + SUCCESS]:
            with self.assertRaises(ValueError):
                check(log=wrong)
        for bad in [dict(outcome={"kind": "assumption", "name": "assumption_1"}),
                    dict(unchecked=["Inv"]), dict(passed=True), dict(trace=[{}])]:
            with self.assertRaises(ValueError):
                check(result=report | bad)
        with self.assertRaises(ValueError):
            check(model=code.replace("assumption_1, ", ""))
