"""python3 -m unittest redteam/engine/test_rewrite_fuzz.py

Tests of the rewrite library and of the fuzzer's oracles. The oracle tests need a spock
binary ($SPOCK, else target/release/spock, else target/gate/spock) and are skipped without
one: they check that a rewrite the design calls unsound is caught, so the comparisons can't
pass vacuously."""
import glob
import os
import random
import shutil
import sys
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, os.path.dirname(HERE))
sys.path.insert(0, HERE)
import rewrite as R  # noqa: E402
import rewrite_fuzz as F  # noqa: E402

CORPUS = sorted(glob.glob(os.path.join(ROOT, "specs", "*.spock"))
                + glob.glob(os.path.join(ROOT, "examples", "*.spock")))


def spock():
    for p in (os.environ.get("SPOCK"), os.path.join(ROOT, "target", "release", "spock"),
              os.path.join(ROOT, "target", "gate", "spock")):
        if p and os.access(p, os.X_OK):
            return p
    return None


class Lexing(unittest.TestCase):
    def test_every_corpus_file_lexes_losslessly_with_balanced_brackets(self):
        for f in CORPUS:
            src = open(f).read()
            code = R.Code(src)
            self.assertEqual("".join(t.text for t in code.toks), src, f)

    def test_bit_vector_literals_and_nested_comments_are_one_token(self):
        toks = [t.text for t in R.lex("x + 254u8 /* a /* b */ c */ - y")
                if t.kind not in ("ws",)]
        self.assertEqual(toks, ["x", "+", "254u8", "/* a /* b */ c */", "-", "y"])

    def test_binder_commas_do_not_split_branches(self):
        code = R.Code("any { any a: P, b: Q { f(a, b) }, g() }")
        self.assertEqual(len(code.split_commas(2, code.partner[1])), 2)


class Reserved(unittest.TestCase):
    def test_reserved_holds_the_built_ins_and_not_user_names(self):
        res = R.reserved(ROOT)
        missing = R.CORE_BUILTINS - res
        self.assertFalse(missing, f"reserved() lost {missing}: the front end's tables moved")
        for w in ("u8", "I64", "to_u16", "wrapping_add", "saturating_mul", "property",
                  "deadlock", "init", "next", "view"):
            self.assertIn(w, res)
        for w in ("State", "Node", "Proc", "x", "msgs"):
            self.assertNotIn(w, res)
        self.assertLess(len(res), 200, "reserved() grew: it may be reading user-facing text")


class Rules(unittest.TestCase):
    def test_every_rule_keeps_every_corpus_file_lexable(self):
        res = R.reserved(ROOT)
        for f in CORPUS[::5]:
            models = F.corpus([os.path.dirname(f)])
            model = next((m for g, m in models if g == f), None)
            if model is None:
                continue
            closure = R.Closure.load(f)
            for name, rule in R.RULES.items():
                for seed in range(2):
                    r = rule(closure, random.Random(seed), {"reserved": res, "model": model})
                    if r is not None:
                        for g, text in r.closure.files.items():
                            R.Code(text)  # raises on an unbalanced or unlexable result

    def test_rename_is_a_bijection_onto_fresh_spellings(self):
        res = R.reserved(ROOT)
        f = os.path.join(ROOT, "specs", "two_phase.spock")
        closure = R.Closure.load(f)
        for seed in range(20):
            r = R.r1_rename(closure, random.Random(seed), {"reserved": res, "model": "three_rms"})
            new = list(r.names.values())
            self.assertEqual(len(set(new)), len(new))
            self.assertFalse(set(new) & (closure.words() | res))

    def test_model_keys_are_never_renamed(self):
        code = R.Code("model m { init = State::init; next = State::next; }")
        keys = {code.t(i) for i in R.model_key_positions(code)}
        self.assertEqual(keys, {"init", "next"})


UNSOUND = """
type P;
const FIRST: P;
struct State { x: P }
impl State {
    action init() -> State { State { x: choose p: P { true } } }
    action stay(self) -> State { self }
    action next(self) -> State { any { self.stay() } }
    fn first(self) -> Bool { self.x == FIRST }
}
model m { type P = {a, b}; const FIRST = a; init = State::init; next = State::next; invariants = [State::first]; }
"""


@unittest.skipUnless(spock(), "needs a spock binary")
class Oracles(unittest.TestCase):
    """A rewrite the design calls unsound, run as if it kept everything, must be caught."""

    def setUp(self):
        self.dir = tempfile.mkdtemp(prefix="rewrite-fuzz-test-")
        os.environ.setdefault("SPOCK_CACHE_DIR", os.path.join(self.dir, "cache"))

    def tearDown(self):
        shutil.rmtree(self.dir, ignore_errors=True)

    def sides(self, before, after, keeps):
        rw = R.Rewrite("U", R.Closure({"u.spock": after}, "u.spock"), keeps, "unsound")
        out = []
        for name, text in (("base", before), ("new", after)):
            p = R.Closure({"u.spock": text}, "u.spock").write(os.path.join(self.dir, name))
            side = F.Side(spock(), p, "m", os.path.join(self.dir, name, "run"), False, keeps)
            self.assertIsNone(side.problem, f"{name}: {side.problem}")
            out.append(side)
        return out[0], out[1], rw

    def test_reordering_atoms_is_caught(self):
        after = UNSOUND.replace("{a, b}", "{b, a}")
        base, new, rw = self.sides(UNSOUND, after, R.KEEP_ALL | {"ir"})
        diffs = F.compare(spock(), base, new, rw, new.spec, False)
        self.assertTrue(any(d.startswith("verdict") for d in diffs), diffs)

    def test_ir_oracle_sees_a_changed_constant(self):
        after = UNSOUND.replace("self.x == FIRST", "self.x != FIRST")
        base, new, rw = self.sides(UNSOUND, after, {"ir"})
        self.assertTrue(F.diff_ir(base, new, rw))

    def test_a_dropped_branch_changes_coverage(self):
        before = UNSOUND.replace("any { self.stay() }", "any { self.stay(), self.go() }") \
            .replace("fn first", "action go(self) -> State { require self.x != FIRST; self }\n    fn first")
        before = before.replace("invariants = [State::first];", "")
        after = before.replace("require self.x != FIRST", "require self.x == FIRST")
        base, new, rw = self.sides(before, after, R.KEEP_ALL)
        diffs = F.compare(spock(), base, new, rw, new.spec, False)
        self.assertTrue(diffs)


if __name__ == "__main__":
    unittest.main()
