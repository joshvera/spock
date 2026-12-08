"""python3 -m unittest redteam/engine/test_cache_fuzz.py

Tests of the fuzzer itself, with spock stubbed out: a finding must come from spock, not from
the tool changing a run's flags between the runs it compares."""
import os
import sys
import tempfile
import threading
import types
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, os.path.dirname(HERE))
sys.path.insert(0, HERE)
import cache_fuzz as C  # noqa: E402


class Parallel(unittest.TestCase):
    def test_a_timeout_in_the_other_run_does_not_cap_this_one_midway(self):
        """Seed 1172563 (long-cache-fuzz, Dec 8): in a PARALLEL step the other config's first
        run timed out and capped self.config at --max-distinct 50000 after this config's two
        cached runs, so its --no-cache run alone was capped. The model deadlocks past 50,000
        states: 11, 11, then 20, reported as a P0 CACHE-VERDICT. The stub answers 20 when
        capped and 11 otherwise, and orders the runs as that seed's did."""
        with tempfile.TemporaryDirectory() as root:
            a = types.SimpleNamespace(spock="spock", corpus=os.path.join(ROOT, "specs"),
                                      steps=0, screen_cap=1.0)
            S = C.Seed(a, root, 0, [["tcp.spock", "two_peers"]])
            other = S.config.copy()
            other.workers = 1
            mine_ran, capped = threading.Event(), threading.Event()
            argvs = []

            def run_in(cmd, timeout, env, cwd):
                if "--workers" in cmd and cmd[cmd.index("--workers") + 1] == "1":
                    mine_ran.wait(5)  # the other's first run times out after this one's first
                    return "timeout", "", ""
                argvs.append(cmd)
                if len(argvs) == 1:
                    mine_ran.set()
                elif len(argvs) == 2:
                    # this config's last run starts only once the timeout capped self.config
                    for _ in range(500):
                        if S.config.max_distinct is not None:
                            break
                        threading.Event().wait(0.01)
                    capped.set()
                code = 20 if "--max-distinct" in cmd else 11
                return code, "{}", ""

            real = C.run_in
            C.run_in = run_in
            try:
                threads = [threading.Thread(target=S.compare, args=(-1, c)) for c in (S.config, other)]
                for t in threads:
                    t.start()
                for t in threads:
                    t.join(10)
            finally:
                C.run_in = real
            S.steps.close()
            self.assertTrue(capped.is_set() and S.config.max_distinct == C.CAP, "the stub's order")
            self.assertEqual(len(argvs), 3)
            self.assertTrue(all("--max-distinct" not in cmd for cmd in argvs), argvs)
            self.assertEqual(S.findings, [])


if __name__ == "__main__":
    unittest.main()
