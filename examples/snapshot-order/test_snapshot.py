"""From a project with spock-cli installed: python3 examples/snapshot-order/test_snapshot.py"""
import json
import os
from pathlib import Path
import subprocess
import sys
import unittest

HERE = Path(__file__).resolve().parent
SPEC = HERE.parent / "snapshot_order.spock"
SPOCK = Path.cwd() / "node_modules/.bin/spock"


class SnapshotOrder(unittest.TestCase):
    def check_case(self, case, *, release_early=False):
        pins = HERE / (case + ".json")
        observe = [sys.executable, HERE / "observe.py", pins]
        if release_early:
            observe.append("--release-early")
        raw = subprocess.run(observe, check=True, capture_output=True, timeout=5).stdout
        events = [json.loads(line) for line in raw.splitlines()]
        self.assertEqual([{"action": e["action"], "args": e["args"]} for e in events],
                         [{"action": None, "args": []}, *json.loads(pins.read_text())])
        for event in events:
            self.assertEqual(set(event["state"]), {"latest", "held"})

        checked = subprocess.run(
            [SPOCK, "trace", SPEC, "-", "--model", "two_views", "--json", "--max-states", "8",
             "--require-all-actions", "--require-all-fields", "--max-stutters", "0"],
            input=raw, capture_output=True, timeout=5,
            env={k: v for k, v in os.environ.items() if k != "SPOCK_BIN"})
        report = json.loads(checked.stdout)
        self.assertEqual((report["version"], report["model"], report["states"]), (1, "two_views", 3))
        return events, checked.returncode, report

    def test_same_write_in_opposite_orders(self):
        for case, captured in [("capture_first", 1), ("publish_first", 2)]:
            with self.subTest(case=case):
                healthy, code, report = self.check_case(case)
                self.assertEqual((code, report["outcome"]["kind"], report["matched"]), (0, "matches", 3))
                self.assertEqual(healthy[-1]["state"], {"latest": 2, "held": {"Captured": captured}})

                faulty, code, report = self.check_case(case, release_early=True)
                outcome = report["outcome"]
                if case == "capture_first":
                    self.assertEqual((code, outcome["kind"], outcome["line"], report["matched"]),
                                     (14, "diverges", 3, 2))
                    self.assertEqual(outcome["misses"][0]["why"]["differences"], [
                        {"path": "held", "seen": {"Captured": 2}, "spec": {"Captured": 1}}])
                else:
                    self.assertEqual((code, outcome["kind"], report["matched"]), (0, "matches", 3))
                    self.assertEqual(faulty, healthy)

                repaired, code, report = self.check_case(case)
                self.assertEqual((code, report["outcome"]["kind"], report["matched"]), (0, "matches", 3))
                self.assertEqual(repaired, healthy)


if __name__ == "__main__":
    unittest.main()
