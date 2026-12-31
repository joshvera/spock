import unittest
from copy import deepcopy

from industry.compare import _snake
from industry.witness_values import Schema
from printed_values import agrees, instrument, printed


class PrintedValueTests(unittest.TestCase):
    def test_reference_uses_only_the_printed_pair(self):
        log = ('Computing initial states...\n<<\"value\", <<3,\n 4>>>>\n'
               'Finished computing initial states: 1 state')
        self.assertEqual(printed(log), "<<3,\n 4>>")
        for broken in ["", log.replace('"value"', '"x"'), log + "\n" + log]:
            with self.assertRaises(ValueError):
                printed(broken)

    def test_preserve_print_argument_and_check_both_observations(self):
        original = '''fn e() -> Int {
    8
}
struct State {
    x: Int,
}
impl State {
    action init() -> State {
        require {
            let _print_args = (("value", e() + 1), true);
            _print_args.1
        };
        State { x: 0 }
    }
}
model probe {
}'''
        bound = original.replace("require {", "let x: Int = 0;\n        require {").replace(
            "State { x: 0 }", "State { x }"
        )
        observed = instrument(bound)
        self.assertIn("let x: Int = 0;", observed)
        self.assertIn("State { x, observed: payload.0.1 }", observed)
        self.assertIn("require payload.1;", observed)
        with self.assertRaises(ValueError):
            instrument(bound.replace("let x: Int = 0;", "let x: Int = 1;"))
        code = instrument(original)
        self.assertIn('(("value", e() + 1), true)', code)
        self.assertIn('observed: payload.0.1', code)
        ty = Schema(code, {}, "", snake=_snake).fields("State")["observed"]
        report = {
            "outcome": {"kind": "invariant", "name": "State::observe"},
            "trace": [{"state": {"x": i, "observed": 9}} for i in [0, 1]],
        }
        self.assertTrue(agrees(report, "9", ty))
        self.assertFalse(agrees(report, "8", ty))
        for index in (0, 1):
            mutated = deepcopy(report)
            mutated["trace"][index]["state"]["observed"] = 8
            self.assertFalse(agrees(mutated, "9", ty))
        self.assertFalse(agrees(dict(report, trace=[]), "9", ty))
        report["outcome"]["name"] = "State.observed: 0..=1"
        self.assertFalse(agrees(report, "9", ty))
        for changed in (original + original, original.replace("_print_args", "_unused")):
            with self.assertRaises(ValueError):
                instrument(changed)

    def test_instrument_accepts_wrapped_inlined_print_layout(self):
        wrapped = '''fn e() -> Int {
    8
}
struct State {
    x: Int,
}
impl State {
    action init() -> State {
        let x: Int = 0;
        require {
            let _print_args = (
                (
                    "value",
                    8 + 1,
                ),
                true,
            );
            _print_args.1
        };
        State { x }
    }
}
model probe {
}'''
        observed = instrument(wrapped)
        self.assertIn("let payload = {\n            let _print_args = (", observed)
        self.assertIn("State { x, observed: payload.0.1 }", observed)
