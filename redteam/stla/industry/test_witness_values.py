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
