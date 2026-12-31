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
    def test_let_bound_defaults_must_reach_the_result_once(self):
        binding = ("        let from_body: Map<String, Option<Bool>> = "
                   "{p -> { let _none: Option<Bool> = None; _none } for p: ProcSet};\n")
        code = (CODE[:CODE.index("        State {")]
                + "        let stack: Map<String, Seq<Msg>> = {p -> [] for p: ProcSet};\n"
                + binding + '        let other: Option<String> = Some("none");\n'
                + "        State { stack, from_body, other }\n    }\n}\n")
        self.assertEqual(fields(code=code), fields())
        self.assertEqual(fields(code=code.replace("stack, from_body, other", "\n            stack,\n"
                                                 "            from_body,\n            other,\n       ")), fields())
        for changed in (
            code.replace("let from_body: Map<String", "let from_body: Map<Other"),
            code.replace("= None;", "= Some(true);"),
            code.replace("stack, from_body, other", "stack, other"),
            code.replace("stack, from_body, other", "stack, from_body: other, other"),
            code.replace(binding, binding * 2),
            code.replace("action init()", "action next()"),
        ):
            with self.assertRaises(ValueError):
                fields(code=changed)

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

    def test_multiple_saved_locals_include_atoms_sets_and_optional_atoms(self):
        module = MODULE.replace("fromBody |-> fromBody[self]",
                                "todo |-> todo[self], name |-> name[self], fromBody |-> fromBody[self]")
        config = CONFIG + "CONSTANTS\nMembers = {a, b}\nNone = None\n"
        program = (
            "type Atom;\nconst MEMBERS: Set<Atom>;\nconst NONE: Atom;\n"
            "const MEMBERS_ATOM: Set<Atom>;\n" + CODE.replace("Option<Bool>", "Option<Atom>")
            .replace("Resume { pc: String,", "Resume { pc: String, todo: Set<Atom>, name: Atom,")
            .replace("    from_body: Map", "    todo: Map<String, Set<Atom>>,\n"
                     "    name: Map<String, Atom>,\n    from_body: Map")
            + "model probe {\n    type Atom = {a, b, None};\n    const MEMBERS = {b, a};\n"
            "    const NONE = None;\n    const MEMBERS_ATOM = {a, b, None};\n}\n"
        )
        schema = fields(module, config, program)
        payload = dict(pc="end", todo=["b", "a"], name="None", from_body="None")
        value = [["main", [{"Resume": payload}]]]
        printed = ('[main |-> <<[pc |-> "end", todo |-> {a, b}, name |-> None, '
                   'fromBody |-> defaultInitValue, procedure |-> "Resume"]>>]')
        self.assertTrue(same_value(printed, value, schema["stack"], {}, _field_name))
        escaped = program.replace("b, None}", "b, none_atom}").replace("NONE = None", "NONE = none_atom")
        stack = fields(module, config, escaped)["stack"]
        renamed = [["main", [{"Resume": dict(payload, name="none_atom")}]]]
        self.assertTrue(same_value(printed, renamed, stack, {}, _field_name))
        self.assertFalse(same_value(printed, value, stack, {}, _field_name))
        self.assertFalse(same_value(printed.replace("name |-> None", 'name |-> "None"'),
                                    renamed, stack, {}, _field_name))
        for text in (
            printed.replace("name |-> None", "name |-> defaultInitValue"),
            printed.replace("defaultInitValue", "None"), printed.replace("{a, b}", "{b}"),
        ):
            self.assertFalse(same_value(text, value, schema["stack"], {}, _field_name))
        for invalid in (
            program.replace("MEMBERS_ATOM = {a, b, None}", "MEMBERS_ATOM = {a, other}"),
            program.replace("todo: Set<Atom>", "todo: Atom"),
            program.replace("todo: Set<Atom>, name: Atom", "name: Atom, todo: Set<Atom>"),
            program + "fn extra() -> Set<Atom> { MEMBERS_ATOM }\n",
        ):
            with self.assertRaises(ValueError):
                fields(module, config, invalid)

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
