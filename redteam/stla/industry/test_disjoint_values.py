"""Disjoint constructors must preserve the exact source value and its type."""
import unittest

if __package__:
    from .compare import _field_name, _snake
    from .replay import _project
    from .witness_values import Schema, Unsupported, same_value
else:
    from compare import _field_name, _snake
    from replay import _project
    from witness_values import Schema, Unsupported, same_value


CODE = """type Atom;
const SLOTS: Set<Atom>;
const MASK: Set<Atom>;

type UnionVal3 =
    | VHigh { val: High }
    | VInt { val: Int }
    | VAtom { val: Atom }

type ConditionalVal =
    | VInt { val: Int }
    | VAtom { val: Atom }

type FieldVal =
    | VRec2 { val: Rec2 }
    | VRec8 { val: Rec8 }

struct Rec2 { t: String, }
struct Rec8 { pe: Int, pid: UnionVal3, }
struct High { e: Int, n: Int, }
struct State { id: UnionVal3, seq: ConditionalVal, opt: FieldVal, pending: Map<Atom, Rec8>, }
model probe {
    type Atom = {s1, s2};
    const SLOTS = {s1, s2};
    const MASK = {s1};
}
"""
CFG = "CONSTANTS\n  Slots = {s1, s2}\n  Mask = {s1}\n"
SOURCE = """---- MODULE Toy ----
CONSTANTS Slots, Mask
High == [e : 1..5, n : 1..10]
Empty == [t |-> "none"]
Link(id) == [pe |-> id.e, pid |-> id.s]
====
"""


def schema(code=CODE, source=SOURCE, config=CFG):
    return Schema(code, {}, config, source, snake=_snake)


class DisjointValues(unittest.TestCase):
    def test_record_number_and_model_value_are_distinct(self):
        fields = schema().fields("State")
        for ctor, raw, text in [
            ("VInt", 7, "7"), ("VAtom", "s1", "s1"),
            ("VHigh", {"e": 5, "n": 1}, "[n |-> 1, e |-> 5]"),
        ]:
            ty = fields["id"]
            value = {ctor: {"val": raw}}
            self.assertTrue(same_value(text, value, ty, {}, _field_name))
            self.assertFalse(same_value(text, {"VWrong": {"val": raw}}, ty, {}, _field_name))
            self.assertFalse(same_value(text, {ctor: {"val": raw, "x": 1}}, ty, {}, _field_name))
        for text, value in [('\"s1\"', "s1"), ("s3", "s3"), ("TRUE", True), ("1", 1)]:
            self.assertFalse(same_value(text, {"VAtom": {"val": value}}, fields["seq"], {}, _field_name))

    def test_configured_domain_and_source_labels_are_required(self):
        for mismatch in [
            schema(config=CFG.replace("Mask = {s1}", "Mask = {s2}")),
            schema(config=CFG + "Other = s1\n"),
            schema(source=SOURCE.replace("Empty ==", "s1 == 1\nEmpty ==")),
            schema(source=SOURCE.replace("n : 1", "m : 1")),
            schema(source=SOURCE.replace("pid |->", "pid2 |->")),
            schema(code=CODE.replace("VRec2 { val: Rec2 }", "VRec2 { val: Rec8 }")),
            schema(code=CODE.replace("VHigh { val: High }", "VHigh { val: Int }")),
        ]:
            with self.assertRaises(Unsupported):
                mismatch.fields("State")

    def test_no_partial_fields_or_ambiguous_record_shapes(self):
        ty = schema().fields("State")["opt"]
        body = {"pe": 1, "pid": {"VInt": {"val": 7}}}
        value = {"VRec8": {"val": body}}
        text = "[pid |-> 7, pe |-> 1]"
        self.assertTrue(same_value(text, value, ty, {}, _field_name))
        for invalid in ("[pe |-> 1]", text.replace("7", "8"), '[t |-> "none", pe |-> 1]'):
            self.assertFalse(same_value(invalid, value, ty, {}, _field_name))
        self.assertFalse(same_value(text, {"VRec2": {"val": body}}, ty, {}, _field_name))

    def test_replay_does_not_invent_an_identifier_for_a_model_value(self):
        model = schema()
        ty = model.fields("State")["pending"]
        labels = {"pe": "pe", "pid": "pid"}
        rec = {"pe": 1, "pid": {"VInt": {"val": 7}}}
        expr = _project("pending", [["s1", rec]], ty, labels, model)
        self.assertNotIn("s1", expr)
        self.assertIn("DOMAIN pending", expr)
        self.assertIn("pid |-> 7", expr)
        rec["pid"] = {"VAtom": {"val": "s2"}}
        self.assertIsNone(_project("pending", [["s1", rec]], ty, labels, model))

    def test_string_and_atom_field_tags_are_not_interchangeable(self):
        code = """type Rids;

type FieldVal =
    | VStr { val: String }
    | VRids { val: Rids }

struct State { holder: FieldVal, }
model probe {
    type Rids = {r1, r2};
}
"""
        cfg = "CONSTANTS Rids = {r1, r2}"
        ty = schema(code=code, config=cfg).fields("State")["holder"]
        for token, wrapper in [('"r1"', "VStr"), ("r1", "VRids")]:
            for tag in ("VStr", "VRids"):
                value = {tag: {"val": "r1"}}
                self.assertEqual(same_value(token, value, ty, {}, _field_name), tag == wrapper)
        outsider = {"VRids": {"val": "r3"}}
        self.assertFalse(same_value("r3", outsider, ty, {}, _field_name))
        for bad in [code.replace("VRids", "VWrong"), code.replace("{r1, r2}", "{r1}"),
                    code.replace("val: Rids", "val: String")]:
            with self.assertRaises(Unsupported):
                schema(code=bad, config=cfg).fields("State")
