"""Literal procedure tags, return addresses and typed PlusCal defaults."""
import unittest

from compare import _field_name, _snake
from witness_values import Schema, same_value


MODULE = r"""---- MODULE Trial ----
CONSTANT defaultInitValue
Init == /\ stack = [self \in ProcSet |-> << >>]
        /\ fromBody = [self \in ProcSet |-> defaultInitValue]
Call(self) ==
    stack' = [stack EXCEPT ![self] =
        <<[procedure |-> "Resume", pc |-> "end", fromBody |-> fromBody[self]]>> \o stack[self]]
Done(self) ==
    stack' = [stack EXCEPT ![self] =
        <<[procedure |-> "Finish", pc |-> "last"]>> \o stack[self]]
====
"""
CONFIG = "CONSTANT defaultInitValue = defaultInitValue\n"
LOG = (
    "  - sentinel collapse: lowered None sentinel to Option<T>\n"
    "  - sentinel name: defaultInitValue\n"
)
CODE = """type Msg =
    | Finish { pc: String }
    | Resume { pc: String, from_body: Option<Bool> }

struct State {
    stack: Map<String, Seq<Msg>>,
    from_body: Map<String, Option<Bool>>,
    other: Option<String>,
}
impl State {
    action init() -> State {
        State {
            stack: {p -> [] for p: ProcSet},
            from_body: {p -> { let _none: Option<Bool> = None; _none } for p: ProcSet},
            other: Some("none"),
        }
    }
}
"""


def fields(source=MODULE, config=CONFIG, code=CODE, log=LOG):
    return Schema(code, {}, config, source, log, _snake).fields("State")


class PlusCalFrames(unittest.TestCase):
    def test_procedure_payload_and_return_site_must_match(self):
        ty = fields()["stack"]
        printed = ('[main |-> <<[pc |-> "end", fromBody |-> defaultInitValue, procedure |-> "Resume"],'
                   ' [procedure |-> "Finish", pc |-> "last"]>>]')
        resume = {"Resume": {"pc": "end", "from_body": "None"}}
        finish = {"Finish": {"pc": "last"}}
        value = [["main", [resume, finish]]]
        self.assertTrue(same_value(printed, value, ty, {}, _field_name))
        for old, new in (
            ("Resume", "Finish"), ("end", "last"), ("fromBody", "from_body"),
            ("defaultInitValue", '"defaultInitValue"'), ("defaultInitValue", "FALSE"),
            ("pc", "fake"), ("Finish", "Missing"),
        ):
            self.assertFalse(same_value(printed.replace(old, new), value, ty, {}, _field_name))
        for first in ({"Resume": {"pc": "end"}}, {"Missing": resume["Resume"]},
                      {"Resume": {"pc": "end", "from_body": False}}, finish):
            self.assertFalse(same_value(printed, [["main", [first, finish]]], ty, {}, _field_name))
        bad = {"Resume": {"pc": "last", "from_body": "None"}}
        self.assertFalse(same_value(printed.replace("end", "last"), [["main", [bad, finish]]], ty,
                                    {}, _field_name))

    def test_defaults_are_confined_to_the_declared_locals(self):
        schema = fields()
        for value, expected in [("None", "defaultInitValue"), ({"Some": False}, "FALSE")]:
            self.assertTrue(same_value(f"[main |-> {expected}]", [["main", value]],
                                       schema["from_body"], {}, _field_name))
        self.assertFalse(same_value("defaultInitValue", "None", schema["other"], {}, _field_name))
        self.assertTrue(same_value('"none"', {"Some": "none"}, schema["other"], {}, _field_name))

    def test_inconsistent_provenance_is_rejected(self):
        for change in (
            dict(source=MODULE.replace('pc |-> "last"', 'pc |-> value')),
            dict(source=MODULE.replace("fromBody[self]", "other[self]")),
            dict(source=MODULE.replace("CONSTANT defaultInitValue", "")),
            dict(source=MODULE.replace("fromBody = ", "other = ")),
            dict(code=CODE.replace("Resume", "Other")),
            dict(code=CODE.replace("from_body: Option<Bool>", "from_body: String")),
            dict(code=CODE.replace("= None;", "= Some(false);")),
            dict(code=CODE.replace("    | Finish", "    | Missing { pc: String }\n    | Finish")),
            dict(config="CONSTANT defaultInitValue = another\n"),
            dict(log=LOG + LOG), dict(log=""),
        ):
            with self.subTest(change=change), self.assertRaises(ValueError):
                fields(**change)
