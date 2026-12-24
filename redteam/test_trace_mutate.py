"""Which answers `engine/trace_mutate.py` accepts from `spock trace`.

Run with `python3 redteam/test_trace_mutate.py`; a stand-in answers for spock, so nothing is built.
"""
import json
import os
import subprocess
import sys
import tempfile
import unittest

TOOL = os.path.join(os.path.dirname(os.path.abspath(__file__)), "engine", "trace_mutate.py")

# Gives one counterexample to `check`, and the response in $FAKE_TRACE to `trace`.
FAKE = """#!{python}
import json, os, sys
if sys.argv[1] == "check":
    print(json.dumps({{"trace": [{{"action": None, "args": [], "state": {{"x": 0}}}}]}}))
else:
    out, code = json.loads(os.environ["FAKE_TRACE"])
    print(out)
    sys.exit(code)
"""


def report(kind, **more):
    return json.dumps({"outcome": {"kind": kind, **more}})


class TraceAnswerTests(unittest.TestCase):
    def harness(self, out, code):
        """The harness's exit on one seed that spock trace answers with `out` and `code`."""
        with tempfile.TemporaryDirectory() as tmp:
            fake, spec = os.path.join(tmp, "spock"), os.path.join(tmp, "a.spock")
            with open(fake, "w") as f:
                f.write(FAKE.format(python=sys.executable))
            os.chmod(fake, 0o755)
            with open(spec, "w") as f:
                f.write("model m {\n}\n")
            env = dict(os.environ, FAKE_TRACE=json.dumps([out, code]),
                       SPOCK_CACHE_DIR=os.path.join(tmp, "cache"))
            return subprocess.run(
                [sys.executable, TOOL, spec, "--seeds", "0:1", "--spock", fake,
                 "--out", os.path.join(tmp, "out")],
                capture_output=True, text=True, env=env, timeout=60).returncode

    def test_a_budget_stop_is_an_answer(self):
        self.assertEqual(self.harness(report("error", cause="budget"), 20), 0)

    def test_an_error_without_a_cause_exits_150_not_20(self):
        self.assertEqual(self.harness(report("error"), 150), 0)
        self.assertEqual(self.harness(report("error"), 20), 1)

    def test_a_budget_stop_that_does_not_exit_20_is_a_finding(self):
        self.assertEqual(self.harness(report("error", cause="budget"), 150), 1)

    def test_exit_20_needs_an_error_report(self):
        self.assertEqual(self.harness(report("diverges", cause="budget"), 20), 1)
        self.assertEqual(self.harness("not json", 20), 1)


if __name__ == "__main__":
    unittest.main()
