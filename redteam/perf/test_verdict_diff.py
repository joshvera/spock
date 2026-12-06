"""python3 -m unittest redteam/perf/test_verdict_diff.py"""
import os
import sys
import unittest

sys.path.insert(0, os.path.dirname(__file__))
import verdict_diff  # noqa: E402


def report(seconds):
    return {
        "outcome": {"kind": "ok"},
        "distinct": 5,
        "generated": 9,
        "depth": 3,
        "coverage": {"actions": [{"action": "a", "trace": [1, 2]}], "seconds": seconds},
    }


class Key(unittest.TestCase):
    def test_runs_that_differ_only_in_cover_time_have_one_verdict(self):
        self.assertEqual(verdict_diff.key(report(0.0027)), verdict_diff.key(report(0.0038)))

    def test_a_different_witness_length_is_a_different_verdict(self):
        other = report(0.0027)
        other["coverage"]["actions"][0]["trace"] = [1]
        self.assertNotEqual(verdict_diff.key(report(0.0027)), verdict_diff.key(other))


if __name__ == "__main__":
    unittest.main()
