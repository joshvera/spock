import json
import unittest

from compare import classify
from replay import confirmed, projection, replay_status

TRACE = r"""Error: Invariant Safe is violated.
Error: The behavior up to this point is:
State 1: <Initial predicate>
/\ x = 0
/\ input = [model |-> "left", enabled |-> TRUE]

State 2: <Advance line 6, col 2 to line 6, col 42 of module Test>
/\ x = 1
/\ input = [model |-> "left", enabled |-> TRUE]

2 states generated, 2 distinct states found, 0 states left on queue.
The depth of the complete state graph search is 2.
Finished in 00s at (2026-12-28 10:00:00)
"""
MODEL = dict(config="INIT Init\nNEXT Next\nINVARIANT Safe\n", code="""
struct State { x: Int, input: Input, }
struct Input { mdl: String, enabled: Bool, }
impl State {
    action advance(self) -> State { self }
}
model probe { invariants = [State::safe]; }
""")
LOG = json.dumps(dict(
    version=1, model="probe", unchecked=[], passed=False, expected="ok", expectation_matched=False,
    outcome=dict(kind="invariant", name="State::safe"), generated=2, distinct=2, depth=2,
    trace=[dict(action="State::advance" if n else None, args=[],
                state=dict(x=n, input=dict(mdl="right", enabled=True))) for n in (0, 1)],
))


class WitnessReplay(unittest.TestCase):
    def test_only_identical_invariant_witnesses_can_be_replayed(self):
        original = classify(12, TRACE, 12, LOG, **MODEL)
        self.assertEqual(original["witness_review"], "state-value")
        predicate = projection(original, LOG, TRACE)
        self.assertIn('model |-> "right"', predicate)
        noted = json.dumps({
            "version": 1, "kind": "note", "spec": "probe.spock", "model": "probe",
            "message": "spock: GPU ineligible (view); falling back to CPU engine",
        }) + "\n" + LOG
        self.assertEqual(projection(original, noted, TRACE), predicate)
        alternate = TRACE.replace('"left"', '"right"')
        self.assertTrue(confirmed(original, 12, alternate, 12, LOG, **MODEL))
        for text in [TRACE, alternate.replace("x = 0", "x = 1"),
                     alternate.replace("Safe", "Other"), alternate + "\nWarning: incomplete"]:
            self.assertFalse(confirmed(original, 12, text, 12, LOG, **MODEL))
        for rc in [0, 11, 13, 124]:
            self.assertFalse(confirmed(original, rc, alternate, 12, LOG, **MODEL))
        for change in [dict(kind="deadlock"), dict(target_match=False),
                       dict(status="unchecked"), dict(witness_review="configuration")]:
            self.assertIsNone(projection(original | change, LOG, TRACE))
            self.assertFalse(confirmed(original | change, 12, alternate, 12, LOG, **MODEL))
        self.assertFalse(original["eligible"])

    def test_alternate_invariant_still_preserves_deferred_liveness(self):
        model = MODEL | {
            "config": MODEL["config"] + "PROPERTY Progress\n",
            "code": MODEL["code"].replace("model probe {", """    fn progress() -> Temporal { eventually(ok) }
model probe { properties = [State::progress];"""),
        }
        setup = "Implied-temporal checking--satisfiability problem has 1 branches.\n"
        ref = setup + TRACE
        other = ref.replace('"left"', '"right"')
        check = json.dumps(json.loads(LOG) | {"unchecked": ["State::progress"]})
        original = classify(12, ref, 12, check, **model)
        self.assertEqual(original["status"], "unchecked")
        self.assertEqual(replay_status(original), "replayed-early-invariant")
        self.assertTrue(confirmed(original, 12, other, 12, check, **model))
        self.assertFalse(confirmed(original, 12, other, 12, LOG, **model))
        self.assertFalse(confirmed(original, 12, other.replace(setup, ""), 12, check, **model))
        self.assertFalse(confirmed(original | {"unchecked": ["State::other"]}, 12, other, 12, check, **model))

    def test_atom_keys_need_configured_identity_before_rendering(self):
        result = classify(12, TRACE, 12, LOG, **MODEL)
        code = """type Actors;
struct State { x: Map<Actors, Int>, input: Bool, }
model probe {
    type Actors = {Client, Server};
}
"""
        report = json.loads(LOG)
        for frame in report["trace"]:
            frame["state"] = {"x": [["Server", 0]], "input": True}
        cfg = "CONSTANTS\nActors = {Client, Server}\n"
        def project(config):
            return projection(result, json.dumps(report), TRACE, code=code, config=config)
        self.assertIn("x[Server] = 0", project(cfg + "Server = Server\n"))
        self.assertNotIn("x[Server]", project(cfg))
        self.assertNotIn("x[Server]", project(cfg + "Server = Client\n"))

    def test_untrusted_strings_are_not_inserted_into_the_module(self):
        original = classify(12, TRACE, 12, LOG, **MODEL)
        malicious = LOG.replace("right", "unexpected ==== code")
        self.assertNotIn("unexpected", projection(original, malicious, TRACE))

    def test_typed_filter_uses_original_enum_labels_and_guards_map_lookups(self):
        code = """type Status =
    | Pending
    | Done

struct State {
    x: Map<(Int, Int), Status>,
    input: Set<String>,
}
"""
        migration = ('optimizations:\n  - string-set enums: synthesized 1 compact unit enum(s)\n'
                     '  - string-set labels: {"Status":[["pending","Pending"],["done","Done"]]}\n')
        result = classify(12, TRACE, 12, LOG, **MODEL)
        report = json.loads(LOG)
        for i, frame in enumerate(report["trace"]):
            frame["state"] = {"x": [[[1, 2], ["Pending", "Done"][i]]], "input": ["x", "y"]}
        def generate():
            return projection(result, json.dumps(report), TRACE, code=code, migration=migration)
        predicate = generate()
        self.assertIn('(DOMAIN x = {<<1, 2>>}) /\\ (x[<<1, 2>>] = "pending")', predicate)
        self.assertIn('(x[<<1, 2>>] = "done")', predicate)
        self.assertIn('(input = {"x", "y"})', predicate)
        self.assertNotIn("Pending", predicate)
        report["trace"][0]["state"]["input"] = ["untrusted ==== code"]
        self.assertNotIn("untrusted", generate())
        for bad in (
            [[[1, 2], "Unknown"]], [[[1, 2], "Pending"], [[1, 2], "Done"]],
            [[[True, 2], "Done"]], [[[1, 2, 3], "Pending"]],
        ):
            report["trace"][0]["state"]["x"] = bad
            self.assertIsNone(generate())
        for bad in ("{}", "null", '{"trace":[], "trace":[]}'):
            self.assertIsNone(projection(result, bad, TRACE))
