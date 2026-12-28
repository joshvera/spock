"""The raw-outcome boundary, including pre-suite baseline executables.

Run with `python3 redteam/test_common.py`; no solvers or model checks are started.
"""
import json
import subprocess
import unittest
from unittest.mock import patch

import common


class RawCommandTests(unittest.TestCase):
    def setUp(self):
        common._RAW.clear()

    def test_new_binary_is_probed_once_and_gets_raw_grading(self):
        probe = subprocess.CompletedProcess([], 0, "usage", "")
        with patch("common.subprocess.run", return_value=probe) as run:
            self.assertEqual(common.raw_command(["new", "check", "a.spock"]),
                             ["new", "check", "a.spock", "--ignore-expect"])
            self.assertEqual(common.raw_command(["new", "prove", "b.spock"]),
                             ["new", "prove", "b.spock", "--ignore-expect"])
            run.assert_called_once_with(["new", "check", "--ignore-expect", "--help"],
                                        capture_output=True, text=True, timeout=30)

    def test_older_baseline_keeps_its_already_raw_interface(self):
        probe = subprocess.CompletedProcess([], 2, "", "unexpected argument '--ignore-expect'")
        with patch("common.subprocess.run", return_value=probe):
            self.assertEqual(common.raw_command(["old", "check", "a.spock"]),
                             ["old", "check", "a.spock"])

    def test_trace_help_and_explicit_raw_mode_are_not_changed(self):
        with patch("common.subprocess.run") as run:
            for command in (["spock", "trace", "a.spock"], ["spock", "check", "--help"],
                            ["spock", "prove", "a.spock", "--ignore-expect"]):
                self.assertEqual(common.raw_command(command), command)
            run.assert_not_called()

    def test_failed_probe_does_not_turn_baselines_into_argument_errors(self):
        with patch("common.subprocess.run", side_effect=OSError("binary not found")):
            self.assertEqual(common.raw_command(["missing", "check", "a.spock"]),
                             ["missing", "check", "a.spock"])

    def test_raw_json_comparison_removes_only_cli_assessment_metadata(self):
        report = {"outcome": {"kind": "invariant"}, "trace": [{"state": {"x": 0}}],
                  "expected": "invariant", "expectation_matched": True, "passed": False}
        with patch("common.run", return_value=(12, json.dumps(report), "")):
            actual, code, _ = common.run_json(["spock", "check", "a.spock"], 10)
        self.assertEqual(code, 12)
        self.assertEqual(actual, {"outcome": report["outcome"], "trace": report["trace"]})

    def test_without_assessment_keeps_every_actual_and_nested_field(self):
        evidence = {"kind": "invariant", "state": {"expected": 7, "passed": True}}
        report = {"expected": "invariant", "expectation_matched": True, "passed": False,
                  "outcome": evidence, "seconds": 1.5, "unchecked": ["live"],
                  "obligations": 4, "unknown": 1, "failures": [evidence]}
        self.assertEqual(common.without_assessment(report), {
            "outcome": evidence, "seconds": 1.5, "unchecked": ["live"],
            "obligations": 4, "unknown": 1, "failures": [evidence]})
        self.assertIn("expected", report, "normalization must not mutate its input")

    def test_other_commands_keep_every_report_field(self):
        report = {"kind": "matches", "passed": True, "expected": "ok"}
        with patch("common.run", return_value=(0, json.dumps(report), "")):
            actual, _, _ = common.run_json(["spock", "trace", "a.spock", "t.jsonl", "--json"], 10)
        self.assertEqual(actual, report)

    def test_graded_run_does_not_add_ignore_expect(self):
        command = ["spock", "check", "a.spock", "--json"]
        with patch("common.raw_command") as raw, patch("common.subprocess.Popen") as popen:
            popen.return_value.communicate.return_value = ("report", "")
            popen.return_value.returncode = 0
            self.assertEqual(common.run(command, 10, raw=False), (0, "report", ""))
        raw.assert_not_called()
        self.assertEqual(popen.call_args.args[0], command)

    def test_graded_suite_rows_keep_assessment_and_skip_raw_mode(self):
        rows = [{"model": "a", "expected": "ok", "passed": True},
                {"model": "b", "expected": "invariant", "passed": False}]
        out = "".join(json.dumps(row) + "\n" for row in rows)
        with patch("common.run", return_value=(1, out, "")) as run:
            actual, code, _ = common.run_graded_rows(["spock", "check", "a.spock", "--json"], 10)
        run.assert_called_once_with(["spock", "check", "a.spock", "--json"], 10, raw=False)
        self.assertEqual((actual, code), (rows, 1))


if __name__ == "__main__":
    unittest.main()
