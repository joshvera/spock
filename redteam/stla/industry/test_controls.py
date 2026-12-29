"""An advisory is evidence only with two independently checked controls."""
from hashlib import sha256
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from compare import classify
from controls import check_advisory
from test_compare_industry import report

NOTICE = (
    "Warning: The invariant Safe is a constant-level formula (i.e., it contains no variables, "
    "primes, or temporal operators) and evaluates to TRUE. To assert constant-level formulas "
    "in your spec, use ASSUME ConstInv. If you optionally want to give the assumption a name, "
    "write ASSUME YourAssumption == ConstInv instead. See "
    "https://explain.tlapl.us/assumptions-and-invariants for additional details.\n"
    "(Use the -nowarning option to disable this warning.)\n"
)
DONE = "Finished in 00s at (2026-12-28 10:00:00)\n"
CLEAN = """Computing initial states...
Model checking completed. No error has been found.
2 states generated, 1 distinct states found, 0 states left on queue.
The depth of the complete state graph search is 1.
""" + DONE
NEGATIVE = """Computing initial states...
Error: Invariant SpockControl is violated by the initial state:
x = 0

""" + DONE
SOURCE = """---- MODULE Probe ----
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Safe == TRUE
====
"""
CONFIG = "INIT Init\nNEXT Next\nINVARIANT Safe\n"
PROGRAM = """struct State { x: Int, }
model probe { invariants = [State::safe]; }
"""
ORIGINAL = report(generated=2, distinct=1, depth=1)
VIOLATION = report(
    outcome={"kind": "invariant", "name": "State::spock_control"},
    passed=False, expectation_matched=False, generated=1, distinct=1, depth=1,
    trace=[dict(action=None, args=[], state=dict(x=0))],
)


class ConstantInvariantTests(unittest.TestCase):
    def check(self, *, notice=NOTICE, positive=CLEAN, negative=NEGATIVE, migration="",
              program=PROGRAM, cfg=CONFIG, checked=VIOLATION):
        model = dict(code=program, migration=migration, config=cfg, source=SOURCE)
        ref = notice + CLEAN
        original = classify(0, ref, 0, ORIGINAL, **model)
        self.assertEqual(original["status"], "warnings-review")
        self.assertFalse(original["eligible"])
        prepared = [PROGRAM.replace("State::safe", "State::spock_control")] * 2

        def run(case, root, exe, stage, seconds, *args, **opts):
            if stage == "migrate":
                text = (root / "p/Probe.tla").read_text()
                operator = "=" if len(prepared) == 2 else "#"
                self.assertIn(f"SpockControl == Safe /\\ (x {operator} x)", text)
                self.assertEqual((root / "p/Probe.cfg").read_text(), CONFIG.replace("Safe", "SpockControl"))
                return 0, 0, "", prepared.pop()
            self.assertEqual(stage, "check")
            return (0, 0, ORIGINAL, None) if prepared else (12, 0, checked, None)

        with tempfile.TemporaryDirectory() as folder, patch("controls.execute", side_effect=run):
            root = Path(folder)
            (root / "p").mkdir()
            files = {}
            for name, text in [("Probe.tla", SOURCE), ("Probe.cfg", cfg)]:
                (root / "p" / name).write_text(text)
                files[name] = sha256(text.encode()).hexdigest()
            case = dict(files=files, project="p", module="Probe.tla", config="Probe.cfg")
            outcome = check_advisory(
                case, root, Path("spock"), 1, original, ref, model,
                captured={"positive": positive, "negative": negative},
            )
            self.assertEqual((root / "p/Probe.tla").read_text(), SOURCE)
            self.assertEqual((root / "p/Probe.cfg").read_text(), cfg)
            return outcome

    def test_requires_both_controls_and_the_same_configured_obligation(self):
        self.assertEqual(self.check(), "Safe")
        for change in (
            dict(notice=NOTICE.replace("Safe", "Unknown")),
            dict(notice=NOTICE.replace("TRUE", "FALSE")),
            dict(notice=NOTICE + "Warning: unrelated\n"),
            dict(notice=NOTICE + "*** Warnings: 2\n"),
            dict(positive=NOTICE + CLEAN),
            dict(positive=CLEAN.replace("2 states", "3 states")),
            dict(negative=NEGATIVE.replace("x = 0", "x = 1")),
            dict(negative=NEGATIVE.replace("SpockControl", "Unknown")),
            dict(migration="diagnostics: defaulted"),
            dict(program=PROGRAM + "// TODO"),
            dict(cfg=CONFIG + "CONSTANT X <- Y\n"),
            dict(checked=ORIGINAL),
        ):
            self.assertIsNone(self.check(**change), change)
