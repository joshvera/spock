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


if __name__ == "__main__":
    unittest.main()
