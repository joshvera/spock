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

KEYS = R.settings(ROOT)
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
                  "deadlock"):
            self.assertIn(w, res)
        # Setting keys are skipped by position, so actions named init and next are renamed.
        for w in ("State", "Node", "Proc", "x", "msgs", "init", "next", "view"):
            self.assertNotIn(w, res)
        self.assertLessEqual({"init", "next", "invariants", "view"}, R.settings(ROOT))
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
                    r = rule(closure, random.Random(seed), {"reserved": res, "keys": KEYS, "model": model})
                    if r is not None:
                        for g, text in r.closure.files.items():
                            R.Code(text)  # raises on an unbalanced or unlexable result

    def test_rename_is_a_bijection_onto_fresh_spellings(self):
        res = R.reserved(ROOT)
        f = os.path.join(ROOT, "specs", "two_phase.spock")
        closure = R.Closure.load(f)
        for seed in range(20):
            r = R.r1_rename(closure, random.Random(seed), {"reserved": res, "keys": KEYS, "model": "three_rms"})
            new = list(r.names.values())
            self.assertEqual(len(set(new)), len(new))
            self.assertFalse(set(new) & (closure.words() | res | KEYS))

    def test_a_rename_after_a_rename_stays_a_bijection(self):
        # queens: `next` is renamed except at model keys; a second rename once reused its image
        res = R.reserved(ROOT)
        f = os.path.join(ROOT, "specs", "queens.spock")
        closure = R.Closure.load(f)
        for seed in range(30):
            ctx = {"reserved": res, "keys": KEYS, "model": "four"}
            a = R.r1_rename(closure, random.Random(seed), ctx)
            b = R.r1_rename(a.closure, random.Random(seed + 1000), ctx)
            if b is not None:
                names = a.then(b).names
                self.assertEqual(len(set(names.values())), len(names))

    def test_model_keys_are_never_renamed(self):
        code = R.Code("model m { init = State::init; next = State::next; }")
        keys = {code.t(i) for i in R.model_key_positions(code)}
        self.assertEqual(keys, {"init", "next"})

    def test_a_model_named_as_the_spec_item_it_uses_ends(self):
        # `model main { spec = main; }` names itself through the spec item: following it
        # recursed without end and crashed nightly run 185 (Dec 8 review).
        code = R.Code("spec main { init = State::init; next = State::next; }\n"
                      "model main { spec = main; deadlock = false; }")
        self.assertEqual(set(R.model_settings(code, "main")), {"init", "next"})
        cyclic = R.Code("model a { ..b; init = State::init; }\nmodel b { ..a; next = State::next; }")
        self.assertEqual(set(R.model_settings(cyclic, "a")), {"init", "next"})


def ctx(model="m"):
    return {"reserved": R.reserved(ROOT), "keys": KEYS, "model": model}


def closure(text):
    return R.Closure({"t.spock": text}, "t.spock")


class Scope(unittest.TestCase):
    """Sites the scope analysis must refuse or handle (the second review's cases)."""

    def test_extract_refuses_a_word_bound_both_inside_and_outside_the_require(self):
        spec = """const x: Int = 5;
struct State { n: Int }
impl State {
    action step(self) -> State {
        let x = 1;
        require x == 1 && any x in 0..=2 { x == 2 };
        self
    }
}"""
        for seed in range(10):
            self.assertIsNone(R.r7_extract_guard(closure(spec), random.Random(seed), ctx()))

    def test_inline_refuses_a_caller_whose_set_literal_binder_shadows_the_body(self):
        spec = """const y: Int = 0;
struct State { n: Int }
impl State {
    fn f(self) -> Bool { y == 0 }
    action step(self) -> State { require any x in {1, 2}, y in {5} { self.f() }; self }
}"""
        for seed in range(10):
            self.assertIsNone(R.r8_inline_fn(closure(spec), random.Random(seed), ctx()))

    def test_binders_after_set_literals_and_in_patterns_are_bound(self):
        code = R.Code("fn f() -> Bool { any x in {1, 2}, y in {5} { any Msg { rm } in S "
                      "{ random z in T { true } } } }")
        self.assertLessEqual({"x", "y", "rm", "z"}, R.bound_words(code, 0, len(code.sig) - 1))

    def test_qualify_leaves_a_constructor_a_const_shadows(self):
        spec = """type Pc = | Rd | Wr
const Wr: Pc = Pc::Rd;
struct State { pc: Pc }
impl State {
    action init() -> State { State { pc: Pc::Wr } }
    action next(self) -> State { State { pc: Rd } }
}"""
        for seed in range(20):
            r = R.r12_qualify(closure(spec), random.Random(seed), ctx())
            if r:
                text = r.closure.files["t.spock"]
                self.assertIn("Pc::Wr", text)
                self.assertIn("const Wr", text)

    def test_qualify_reaches_every_constructor_of_a_type(self):
        spec = """type Pc = | Rd | Wr | Done
struct State { pc: Pc }
impl State {
    action next(self) -> State { State { pc: if self.pc == Rd { Wr } else { Done } } }
}"""
        seen = set()
        for seed in range(20):
            r = R.r12_qualify(closure(spec), random.Random(seed), ctx())
            if r:
                seen |= {c for c in ("Rd", "Wr", "Done") if f"Pc::{c}" in r.closure.files["t.spock"]}
        self.assertEqual(seen, {"Rd", "Wr", "Done"})

    def test_next_branches_split_at_top_level_commas_only(self):
        code = R.Code("any { any x in {1, 2}, y in {2} { a }, self.reset() }")
        self.assertEqual(len(code.split_commas(2, code.partner[1])), 2)

    def test_a_nested_pattern_is_not_a_literal(self):
        spec = """type Msg = | Ping { a: Int, b: Int } | Nop
struct State { m: Option<Msg> }
impl State {
    fn f(self) -> Int { match self.m { Some(Ping { a, .. }) => a, _ => 0 } }
}"""
        self.assertEqual(R.literal_sites(R.Code(spec), R.decls(closure(spec))), [])

    def test_a_require_condition_ends_at_its_own_semicolon(self):
        code = R.Code("action a(self) -> S { require ({ let k = self.n; k > 0 }) && b; self }")
        (lo, hi), = R.require_conditions(code)
        self.assertEqual(code.t(hi), "b")

    def test_touched_actions_follow_a_later_rename(self):
        spec = R.read(os.path.join(ROOT, "specs", "two_phase.spock"))
        r6 = R.r6_require_true(closure(spec), random.Random(1), ctx("three_rms"))
        r1 = R.r1_rename(r6.closure, random.Random(2), ctx("three_rms"))
        both = r6.then(r1)
        self.assertEqual(both.touched, {R.map_text(a, r1.names) for a in r6.touched})


class IrNames(unittest.TestCase):
    def test_types_and_paths_are_mapped_but_not_the_front_ends_english(self):
        names = {"Proc": "zq1", "a": "zq2", "State": "zq3"}
        self.assertEqual(F.map_name("Option<(Proc, Proc)>", names), "Option<(zq1, zq1)>")
        self.assertEqual(F.map_name("State::next (to a state)", names), "zq3::next (to a state)")
        self.assertEqual(F.map_name("refines m via State::a (weakly_fair m::State::a, disabled)", names),
                         "refines m via zq3::zq2 (weakly_fair m::zq3::zq2, disabled)")
        self.assertEqual(F.map_name("refines m via State::a: next", {"next": "zq4", "a": "zq2"}),
                         "refines m via State::zq2: next")
        self.assertEqual(F.map_name("(key)", {"key": "zq5"}), "(key)")
        self.assertEqual(F.map_name("fairness (weakly_fair action 3, disabled)", {"fairness": "zq6"}),
                         "fairness (weakly_fair action 3, disabled)")

    def test_a_typed_binder_ends_at_its_body(self):
        code = R.Code("any { any c: Client, s: Set<R> { self.f(c, s) }, self.g() }")
        self.assertEqual(len(code.split_commas(2, code.partner[1])), 2)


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
