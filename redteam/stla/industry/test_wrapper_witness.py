"""Witness controls for wrappers assigning both atoms and a literal function."""
import json
import unittest

if __package__:
    from .test_compare_industry import CONFIG, SOURCE, TRACE, failure
    from .compare import classify
else:
    from test_compare_industry import CONFIG, SOURCE, TRACE, failure
    from compare import classify

WRAPPER = """---- MODULE Toy ----
EXTENDS Parent, TLC
CONSTANTS a, b
Key == {1, 2}
Clients == {a, b}
Assignment == a :> 1 @@ b :> 1
====
"""
PARENT = r"""---- MODULE Parent ----
EXTENDS Integers, Sequences
CONSTANTS KEY
CONSTANTS ACTOR
CONSTANTS PRIMARY
KeyWriteTypeInv ==
  key_write \in [KEY -> Seq([ts : Nat, type : {"write"}, start_ts : Nat] \union
                            [ts : Nat, type : {"rollback"}])]
====
"""
CFG = """CONSTANTS
  a = a
  b = b
  ACTOR <- Clients
  KEY <- Key
  PRIMARY <- Assignment
""" + CONFIG
DECL = """type ACTOR;
const KEY: Set<Int>;
const PRIMARY: Map<ACTOR, Int>;
type KeyWrite =
    | Write { ts: Nat, start_ts: Nat }
    | Rollback { ts: Nat }

"""
CODE = DECL + SOURCE.replace("history: Seq<Int>,", """
    actors: Set<ACTOR>,
    key_write: Map<Int, Seq<KeyWrite>>,""").replace("model probe { ", """model probe {
    type ACTOR = {a, b};
    const KEY = {1, 2};
    const PRIMARY = {a -> 1, b -> 1};
    """).replace("; }", ";\n}")
PRINTED = '<<<<[ts |-> 5, type |-> "write", start_ts |-> 2], [ts |-> 3, type |-> "rollback"]>>, <<>>>>'
VALUE = [[1, [{"Write": {"ts": 5, "start_ts": 2}}, {"Rollback": {"ts": 3}}]], [2, []]]


def logs():
    ref = TRACE.replace("Invariant NoLateCAS is violated", "Deadlock reached")
    trace = json.loads(failure())["trace"]
    for frame, prior in zip(trace, ("<<>>", "<<1, 2>>", "<<1, 2, 2>>"), strict=True):
        del frame["state"]["history"]
        frame["state"].update(actors=["a", "b"], key_write=VALUE)
        ref = ref.replace("history = " + prior + "\n", "actors = {b, a}\n/\\ key_write = " + PRINTED + "\n")
    return ref, failure(trace=trace, outcome={"kind": "deadlock"})


class WrapperWitnessTests(unittest.TestCase):
    def check(self, *, code=CODE, source=WRAPPER, extension=PARENT, config=CFG, change=None, valid=False):
        ref, log = logs()
        if change:
            ref = ref.replace(*change, 1)
        row = classify(11, ref, 11, log, code=code, source=source, extension=extension, config=config)
        self.assertEqual(row["status"], "witness-match" if valid else "same-failure-class-review", row)
        self.assertFalse(row["eligible"])

    def test_exact_constant_bindings(self):
        self.check(valid=True)
        self.check(extension="")
        self.check(extension=PARENT.replace("Parent", "Other"))
        self.check(extension=PARENT.replace("Integers", "Other"))
        self.check(source=WRAPPER.replace("b :> 1", "a :> 1"))
        self.check(source=WRAPPER.replace("b :> 1", "b :> 2"))
        self.check(config=CFG.replace("b = b", "b = a"))
        self.check(config=CFG.replace("PRIMARY <-", "KEY <-"))
        self.check(config=CFG.replace("Clients", "Assignment"))
        self.check(config=CFG + "SYMMETRY Symmetry\n")
        self.check(code=CODE.replace("{a, b}", "{a, x}"))
        self.check(code=CODE.replace("b -> 1", "b -> 2"))
        self.check(code=CODE.replace("{1, 2}", "{2}"))

    def test_discriminant_payload_and_every_state_must_match(self):
        self.check(extension=PARENT.replace('"write"', '"WRITE"'))
        self.check(extension=PARENT.replace('type : {"rollback"}', 'type : {"write"}'))
        self.check(extension=PARENT.replace("ts : Nat", "ts : Int"))
        self.check(code=CODE.replace("Rollback", "Skip"))
        self.check(code=CODE.replace("start_ts: Nat", "start_ts: Int"))
        self.check(change=('"write"', '"rollback"'))
        self.check(change=("type |->", "kind |->"))
        self.check(change=("start_ts |-> 2", "start_ts |-> 3"))
        self.check(change=("actors = {b, a}", "actors = {b, c}"))
