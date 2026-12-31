"""Validate offline reference logs independently of an installed CLI."""

import json
import tempfile
import unittest
from pathlib import Path
from zipfile import ZipFile

from cases import materialize
from regressions import BASE, select, verify
from run import discover
from upstream import source


class RegressionTests(unittest.TestCase):
    def test_inventory_and_archived_verdicts(self):
        with source() as (root, _), tempfile.TemporaryDirectory() as tmp:
            count = 0
            for suite, fixtures in [
                ("files", list(discover(root))),
                ("cases", materialize(root, Path(tmp))),
            ]:
                selected, records, _ = select(suite, fixtures)
                count += len(selected)
                self.assertEqual({row["id"] for row in selected}, records.keys())
                for row in selected:
                    status = records[row["id"]]["status"]
                    rc, log = row["reference"]
                    self.assertTrue(log)
                    if status == "clean-match":
                        self.assertEqual(rc, 0)
                    else:
                        self.assertIn(rc, (11, 12, 13))
                with self.assertRaisesRegex(ValueError, "selection"):
                    select(suite, fixtures[:-1])
            with ZipFile(BASE / "oracles.zip") as archive:
                self.assertEqual(len(archive.namelist()), count)
                self.assertEqual(len(set(archive.namelist())), count)

    def test_regression_checks_every_expected_outcome(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            results = root / "results.jsonl"
            expected = {"a": {"status": "witness-match"}}
            match = json.dumps(dict(id="a", status="witness-match")) + "\n"
            results.write_text(match)
            verify(root, expected)
            for status in ("clean-match", "early-witness", "migration-rejected"):
                results.write_text(json.dumps(dict(id="a", status=status)))
                with self.assertRaisesRegex(SystemExit, "expected witness-match"):
                    verify(root, expected)
            for lines in ("", match * 2):
                results.write_text(lines)
                with self.assertRaisesRegex(ValueError, "incomplete"):
                    verify(root, expected)
