"""python3 -m unittest bench/perf/test_perf.py"""
import argparse
import os
import sys
import unittest

sys.path.insert(0, os.path.dirname(__file__))
import perf  # noqa: E402


def run(wall, rss, answer="a"):
    return {"failed": False, "consistent": True, "answer": answer, "wall": wall, "rss_mb": rss}


def args(gate=None):
    return argparse.Namespace(max_time=0.15, min_seconds=0.25, max_rss=0.10, min_mb=16,
                              gate=gate)


POINT = {"model": "m", "workers": 1, "engines": {
    "reference": run(10.0, 100.0),
    "head": run(10.0, 100.0),
    "unpacked": run(10.0, 400.0),
}}


class Compare(unittest.TestCase):
    def test_every_engine_is_gated_by_default(self):
        self.assertEqual(len(perf.compare([POINT], "reference", args())), 1)

    def test_an_ungated_engine_is_measured_but_not_gated(self):
        self.assertEqual(perf.compare([POINT], "reference", args(["head"])), [])

    def test_an_ungated_engine_must_still_answer_the_same(self):
        point = {**POINT, "engines": {**POINT["engines"], "unpacked": run(10, 100, "b")}}
        self.assertEqual(len(perf.compare([point], "reference", args(["head"]))), 1)


    def test_no_engine_is_gated_when_the_gate_is_empty(self):
        self.assertEqual(perf.compare([POINT], "reference", args([])), [])


def crossed(distinct):
    """A spock reference and a warpspec engine whose own answers differ in shape, agreeing or
    not on the common answer."""
    spock = {**run(1.0, 10.0, {"outcome": {"kind": "ok"}, "generated": 7}), "kind": "spock",
             "common": {"passed": True, "distinct": 5, "depth": 2}}
    warpspec = {**run(1.0, 10.0, {"passed": True, "distinct": distinct, "depth": 2}),
                "kind": "warpspec",
                "common": {"passed": True, "distinct": distinct, "depth": 2}}
    return {"model": "m", "workers": 1, "engines": {"spock": spock, "warpspec": warpspec}}


class Kinds(unittest.TestCase):
    def test_a_bare_binary_is_spock(self):
        self.assertEqual(perf.parse_engine("a=bin/spock,SPOCK_PACK=0")["kind"], "spock")

    def test_a_prefix_names_the_kind(self):
        engine = perf.parse_engine("w=warpspec:bin/warpspec,WARPSPEC_CACHE_DIR=c")
        self.assertEqual((engine["kind"], os.path.basename(engine["bin"]), engine["env"]),
                         ("warpspec", "warpspec", {"WARPSPEC_CACHE_DIR": "c"}))

    def test_kinds_agree_on_the_common_answer(self):
        self.assertEqual(perf.compare([crossed(5)], "spock", args([])), [])

    def test_kinds_disagree_on_the_common_answer(self):
        self.assertEqual(len(perf.compare([crossed(6)], "spock", args([]))), 1)

    def test_common_answers_read_each_report(self):
        self.assertEqual(
            perf.common({"outcome": {"kind": "ok"}, "distinct": 5, "depth": 2}, "spock"),
            perf.common({"result": "ok", "stats": {"distinct": 5, "depth": 2}}, "warpspec"))

    def test_warpspec_skips_its_cache_unless_given_one(self):
        model = {"tla": "S.tla", "cfg": "S.cfg"}
        cold = perf.parse_engine("w=warpspec:ws")
        warm = perf.parse_engine("w=warpspec:ws,WARPSPEC_CACHE_DIR=c")
        self.assertIn("--no-cache", perf.warpspec_command(cold, model, 4))
        self.assertNotIn("--no-cache", perf.warpspec_command(warm, model, 4))


if __name__ == "__main__":
    unittest.main()


class EngineRoot(unittest.TestCase):
    MODEL = {"name": "m", "spec": "/shared/specs/a.spock", "rel": "specs/a.spock",
             "model": "x", "args": []}

    def test_an_engine_without_a_root_reads_the_shared_spec(self):
        engine = {"name": "old", "bin": "/b", "env": {}}
        self.assertEqual(perf.spock_command(engine, self.MODEL, 1)[-1], "/shared/specs/a.spock")

    def test_an_engine_root_reroots_the_spec(self):
        engine = {"name": "head", "bin": "/b", "env": {}, "root": "/new"}
        self.assertEqual(perf.spock_command(engine, self.MODEL, 1)[-1], "/new/specs/a.spock")
