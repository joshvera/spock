"""Concrete trace equality across the representations emitted by both tools."""
import json
import unittest

if __package__:
    from .test_compare_industry import CONFIG, SOURCE, TRACE, failure
    from .compare import classify
else:
    from test_compare_industry import CONFIG, SOURCE, TRACE, failure
    from compare import classify


class StructuredWitnessTests(unittest.TestCase):
    def check(self, ty, value, printed, *, declarations="", expected=True):
        trace = json.loads(failure())["trace"]
        for frame in trace:
            frame["state"]["history"] = value
        ref = TRACE
        for prior in ("<<>>", "<<1, 2>>", "<<1, 2, 2>>"):
            ref = ref.replace("history = " + prior + "\n", "history = " + printed + "\n")
        code = declarations + SOURCE.replace("history: Seq<Int>", f"history: {ty}")
        row = classify(12, ref, 12, failure(trace=trace), code=code, config=CONFIG)
        self.assertFalse(row["eligible"])
        self.assertEqual(row["status"], "witness-match" if expected else "same-failure-class-review", row)

    def test_nested_sets_of_records_in_a_map_keep_keys_and_field_names(self):
        decl = "struct Entry { request_id: Int, labels: Set<String>, ready: Bool, }\n"
        ty = "Map<String, Set<Entry>>"
        label = "], @@ x |-> 8"
        value = [["x", []], ["Y", [dict(request_id=2, labels=[label, "a"], ready=False)]]]
        printed = '[ Y |-> {[labels |-> {"a", "], @@ x |-> 8"}, ready |-> FALSE,\n  requestID |-> 2]}, x |-> {} ]'
        self.check(ty, value, printed, declarations=decl)
        for old, new in (("Y |", "y |"), ("FALSE", "0"), ("requestID", "id"),
                         ("FALSE", "TRUE"), ("x |-> {}", "Y |-> {}"), ("x |-> {}", "x |-> {}, more |-> {}"),
                         ("8", "9"), ("2]", "2, requestID |-> 2]")):
            with self.subTest(old=old, new=new):
                self.check(ty, value, printed.replace(old, new, 1), declarations=decl, expected=False)
        self.check(ty, value + [["x", []]], printed, declarations=decl, expected=False)
        self.check(ty, value, printed, declarations=decl + decl, expected=False)

    def test_integer_map_keys_are_one_based_when_printed_as_tuples(self):
        decl = "type Pages = 1..=N;\n"
        ty = "Map<Pages, Seq<(Bool, Int)>>"
        value = [[2, []], [1, [[True, -1], [False, 5]]]]
        printed = "<< << <<TRUE, -1>>, <<FALSE, 5>> >>, <<>> >>"
        self.check(ty, value, printed, declarations=decl)
        for bad in ([[2, []], [0, value[1][1]]], [[2, []], [1, list(reversed(value[1][1]))]],
                    [[2, []], [1, [[1, -1], [False, 5]]]], [[1, []], [1, value[1][1]]], value[:1]):
            self.check(ty, bad, printed, declarations=decl, expected=False)
        self.check(ty, value, printed + " suffix", declarations=decl, expected=False)
        self.check(ty, value, printed, declarations=decl * 2, expected=False)
        self.check("Seq<Seq<(Bool, Int)>>", value, printed, expected=False)

    def test_function_with_tuple_keys_and_nested_set_intervals(self):
        ty = "Map<(String, Int), Set<Int>>"
        value = [[["key", 0], [3, 1, 2]], [["key", 1], []]]
        printed = '(<<"key", 1>> :> {} @@\n  <<"key", 0>> :> 1..3)'
        self.check(ty, value, printed)
        for old, new in (("1..3", "1..10000000000000000"), ("1..3", "2..4"),
                         ("1..3", "{3, 1, 2, 1}"), ("@@", ","), ("0>>", "1>>"),
                         ("1..3", "1.3"), (":>", "|->"), ('"key"', "key")):
            with self.subTest(old=old):
                self.check(ty, value, printed.replace(old, new), expected=False)

    def test_unsupported_or_ambiguous_types_do_not_match_empty_values(self):
        for ty, decl in (("Set<Unknown>", ""), ("Set<(Int,)>", ""), ("Set<Set<Int>", ""),
                         ("Set<Bad>", "struct Bad { items: Set<Bad> }\n"),
                         ("Set<Thing>", "struct Thing { x: Int }\ntype Thing = 0..5;\n")):
            self.check(ty, [], "{}", declarations=decl, expected=False)


class EnumWitnessTests(unittest.TestCase):
    labels = {"Phase": [["idle", "Idle"], ["busy", "Busy"], ["done", "Done"]]}
    code = "type Phase =\n    | Idle\n    | Busy\n    | Done\n\n" + SOURCE.replace("phase: String", "phase: Phase")

    def check(self, *, labels=None, code=None, ref=TRACE, value="Busy", expected=False):
        frames = json.loads(failure())["trace"]
        for frame, label in zip(frames, ("Idle", value, "Done")):
            frame["state"]["phase"] = label
        if not isinstance(labels, str):
            labels = json.dumps(self.labels if labels is None else labels)
        log = ("optimizations:\n  - string-set enums: synthesized 1 compact unit enum(s)\n"
               "  - string-set labels: " + labels + "\n")
        row = classify(12, ref, 12, failure(trace=frames), code=code or self.code, config=CONFIG,
                       migration=log)
        self.assertFalse(row["eligible"])
        status = "witness-match" if expected else "same-failure-class-review"
        self.assertEqual(row["status"], status, row)

    def test_only_proven_constructor_pairs_preserve_the_original_string(self):
        self.check(expected=True)
        self.check(value="busy")
        self.check(value="Done")
        self.check(value={"Busy": None})
        self.check(ref=TRACE.replace('"busy"', '"Busy"'))
        self.check(ref=TRACE.replace('"busy"', "Busy"))
        self.check(code=self.code.replace("    | Busy", "    | Other"))
        self.check(code=self.code.replace("    | Done", "    | Done\n    | Extra"))
        self.check(code=self.code + "type Phase = | Another\n")
        self.check(code=self.code.replace("    | Busy", "    | Busy { n: Int }"))

    def test_incomplete_or_ambiguous_label_maps_cannot_certify_a_trace(self):
        entries = self.labels["Phase"]
        for labels in (
            {}, {"Phase": []}, {"Other": entries}, {"Phase": entries[:-1]},
            {"Phase": entries[::-1]}, {"Phase": entries + [["Busy", "Busy"]]},
            {"Phase": entries + [["busy", "Other"]]}, {"Phase": entries + [["x", "X"]]},
            {"Phase": [entries[0], ["busy", "Done"], entries[2]]},
            {"Phase": [entries[0], ["busy", []], entries[2]]},
            "{}", '{"Phase":[],' + json.dumps(self.labels)[1:],
            json.dumps(self.labels) + "\n  - string-set labels: {}",
            json.dumps(self.labels) + " trailing",
        ):
            with self.subTest(labels=labels):
                self.check(labels=labels)

    def test_field_renaming_is_consistent_and_collision_free(self):
        ref = TRACE.replace("phase =", "exists =")
        code = SOURCE.replace("phase: String", "exists_v: String")
        frames = json.loads(failure())["trace"]
        for frame in frames:
            frame["state"]["exists_v"] = frame["state"].pop("phase")
        for text, expected in (
            (ref, "witness-match"),
            (ref.replace("exists =", "exists_v =", 1), "same-failure-class-review"),
            (ref.replace("delta =", "exists_v ="), "same-failure-class-review"),
        ):
            row = classify(12, text, 12, failure(trace=frames), code=code, config=CONFIG)
            self.assertEqual(row["status"], expected)


class ModelValueTests(unittest.TestCase):
    def check(self, *, ref=None, values=None, domain="n1, n2", cfg="n2, n1", expected=False):
        code = "type Nodes;\n" + SOURCE.replace("ids: Set<Int>", "ids: Set<Nodes>")
        code = code.replace("model probe { ", "model probe {\n    type Nodes = {" + domain + "};\n    ")
        code = code.replace("; }", ";\n}")
        trace = json.loads(failure())["trace"]
        trace[1]["state"]["ids"] = ["n2", "n1"] if values is None else values
        trace[2]["state"]["ids"] = ["n2"]
        ref = TRACE.replace("{1, 2}", ref or "{n1, n2}").replace("{2}", "{n2}")
        config = CONFIG + "CONSTANT Nodes = {" + cfg + "}\n"
        row = classify(12, ref, 12, failure(trace=trace), code=code, config=config)
        self.assertEqual(row["status"], "witness-match" if expected else "same-failure-class-review", row)

    def test_model_values_must_be_bare_members_of_both_domains(self):
        self.check(expected=True)
        self.check(ref='{"n1", "n2"}')
        self.check(ref="{n2, n3}", values=["n2", "n3"])
        self.check(ref="{n1, n1}", values=["n1", "n1"])
        self.check(ref="{n2, TRUE}", values=["n2", "TRUE"], domain="n2, TRUE", cfg="n2, TRUE")
        self.check(domain="n1,n2,n3")
        self.check(domain="n1,n2,n2")
        self.check(cfg="n1,n1")
        self.check(cfg='"n1","n2"')
        self.check(cfg="n1,n2}\nCONSTANT Nodes={n1,n2")


class ConstantWitnessTests(unittest.TestCase):
    source = """---- MODULE Toy ----
EXTENDS Base
Small == 2
----
MC_Inputs == <<"a", "b", "b">>
====
"""
    config = "CONSTANTS\nN <- Small\nInputs <- MC_Inputs\n" + CONFIG
    code = ("const N: Int;\nconst INPUTS: Seq<String>;\n" + SOURCE.replace(
        "probe { ", 'probe {\n    const N = 2;\n    const INPUTS = ["a", "b", "b"];\n    '
    ).replace("; }", ";\n}"))

    def check(self, source=None, code=None, config=None, expected=False):
        row = classify(12, TRACE, 12, failure(), code=code or self.code, config=config or self.config,
                       source=self.source if source is None else source)
        self.assertEqual(row["status"], "witness-match" if expected else "same-failure-class-review", row)

    def test_only_complete_literal_overrides_with_matching_bindings(self):
        self.check(expected=True)
        self.check(source="")
        self.check(config=self.config.replace("CONSTANTS", "PROPERTY"))
        self.check(config=self.config.replace("CONSTANTS", ""))
        self.check(source=self.source.replace("Small == 2", "====\\nSmall == 2").removesuffix("====\\n"))
        self.check(source=self.source.replace("Small == 2", "    Small == 2"))
        for replacement in ("Small == 3", "Small == 2\n+ 1", "Small == 2+0", "(* Small == 2\n----\n*)",
                            "Small == 2\nSmall == 2", "N == 7\nSmall == 2", "Small(x) == 2"):
            self.check(self.source.replace("Small == 2", replacement))
        self.check(code=self.code.replace("N: Int", "N: Bool"))
        self.check(code=self.code.replace('"a", "b"', '"b", "a"'))
        self.check(code=self.code.replace('"b", "b"', '"b"'))
        for cfg in ("N <- Wrong", "Small <- Another", "N = 2", "Unverified <- Small"):
            self.check(config=self.config + cfg + "\n")

    def test_literal_tuple_overrides_require_exact_arity_and_each_typed_slot(self):
        code = self.code.replace("Seq<String>", "(String, String, String)").replace(
            '["a", "b", "b"]', '("a", "b", "b")'
        )
        self.check(code=code, expected=True)
        self.check(code=code.replace("String, String, String", "String, Int, String"))
        self.check(code=code.replace('("a", "b", "b")', '("b", "a", "b")'))
        self.check(code=code.replace("String, String, String", "String, String"))

    def test_string_set_override_requires_bijective_label_provenance(self):
        code = EnumWitnessTests.code.replace("probe { ", "probe {\n    ").replace("; }", ";\n}")
        frames = json.loads(failure())["trace"]
        for frame in frames:
            frame["state"]["phase"] = frame["state"]["phase"].title()
        log = ("optimizations:\n  - string-set enums: synthesized 1 compact unit enum(s)\n"
               "  - string-set labels: " + json.dumps(EnumWitnessTests.labels) + "\n")
        for raw, ok in (('{"done", "idle", "busy"}', True), ('{"idle","idle","done"}', False),
                        ('{"done","busy","Idle"}', False), ('{"busy","idle"}', False)):
            row = classify(12, TRACE, 12, failure(trace=frames), code=code, migration=log,
                           config="CONSTANT\nphase <- Small\n" + CONFIG,
                           source="---- MODULE Toy ----\nSmall == " + raw + "\n====")
            self.assertEqual(row["status"], "witness-match" if ok else "same-failure-class-review", row)
