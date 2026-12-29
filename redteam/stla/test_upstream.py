"""Offline coverage and provenance checks for the pinned sTLA+ corpus."""

import io
import tarfile
import tempfile
import unittest
from collections import Counter
from pathlib import Path
from unittest.mock import patch

import upstream
from cases import materialize
from run import discover


class UpstreamTests(unittest.TestCase):
    def test_configuration_pairings(self):
        with upstream.source() as (root, revision):
            self.assertEqual(revision, upstream.REVISION)
            tests = root / "tests"
            modules = set(tests.rglob("*.tla"))
            configs = set(tests.rglob("*.cfg"))
            self.assertEqual(len(modules), 798)
            self.assertEqual(len(configs), 790)
            files = list(discover(root))
            self.assertCountEqual(
                (row["id"] for row in files),
                (path.relative_to(root).as_posix() for path in configs),
            )
            alternate = {
                "compare/lines/Bad.cfg": "M.tla",
                "compare/lines/Live.cfg": "M.tla",
                "spec/model/CrewMC5.cfg": "CrewMC.tla",
            }
            for row in files:
                config = root / row["id"]
                expected = alternate.get(
                    config.relative_to(tests).as_posix(), config.with_suffix(".tla").name
                )
                self.assertEqual(row["config"], str(config))
                self.assertEqual(row["module"], str(config.with_name(expected)))
                self.assertIsNone(row["excluded"])

            # Every module outside a root pairing is accounted for. A new
            # unpaired module should trigger review even if totals do not change.
            roots = {Path(row["module"]) for row in files}
            self.assertEqual(
                {path.relative_to(tests).as_posix() for path in modules - roots},
                {
                    "spec/found/AnI.tla",
                    "spec/found/Inst.tla",
                    "spec/found/KeptChangedIn.tla",
                    "spec/found/SameVariableTwiceInner.tla",
                    "spec/model/Crew.tla",
                    "compare/lines/A.tla",
                    "compare/lines/A2.tla",
                    "compare/lines/E.tla",
                    "compare/lines/N.tla",
                    "compare/lines/U.tla",
                    "compare/lines/d/M.tla",
                },
            )
        self.assertFalse(root.exists())

    def test_command_line_inputs(self):
        with upstream.source() as (root, _):
            lines = root / "tests/compare/lines"
            self.assertEqual(
                (lines / "d/M.tla").read_bytes(), (lines / "M.tla").read_bytes()
            )
            commands = (lines / "lines.txt").read_text(encoding="utf-8").splitlines()
            commands = [s for s in commands if s.strip() and not s.startswith("#")]
            self.assertEqual(len(commands), 428)

    def test_inline_case_inventory(self):
        with upstream.source() as (root, _):
            tests = root / "tests"
            declared = [
                f"{path.relative_to(root).as_posix()}/{line[6:].strip()}"
                for path in (tests / "compare/cases").rglob("*.txt")
                for line in path.read_text(encoding="utf-8").splitlines()
                if line.startswith("@case ")
            ]
            cases = materialize(root, root / "inline")
            self.assertEqual(len(set(declared)), 1889)
            self.assertCountEqual((row["id"] for row in cases), declared)
            self.assertEqual(
                Counter(row["excluded"] for row in cases),
                {
                    None: 1682,
                    "other tool or JVM options": 129,
                    "multiple commands or fixture edits": 54,
                    "special TLC mode": 16,
                    "Java override": 6,
                    "missing M.tla or M.cfg": 2,
                },
            )

    def test_bad_digest_stops_before_unpacking(self):
        with patch.object(upstream, "SHA256", "0" * 64):
            with self.assertRaisesRegex(ValueError, "SHA-256"), upstream.source():
                self.fail("fixture archive accepted with the wrong digest")

    def test_archive_rejects_unsafe_members(self):
        for name, kind in [
            ("tests/spec/../escape.cfg", tarfile.REGTYPE),
            ("tests/spec/M.tla", tarfile.SYMTYPE),
            ("tests/spec/M.tla", tarfile.LNKTYPE),
            ("tests/spec/driver.py", tarfile.REGTYPE),
        ]:
            with self.subTest(name=name, kind=kind), tempfile.TemporaryDirectory() as tmp:
                data = io.BytesIO()
                with tarfile.open(
                    fileobj=data,
                    mode="w:xz",
                    pax_headers={"comment": upstream.REVISION},
                ) as archive:
                    member = tarfile.TarInfo(name)
                    member.type = kind
                    archive.addfile(member)
                with self.assertRaisesRegex(ValueError, "invalid sTLA"):
                    upstream._unpack(data.getvalue(), Path(tmp))
                self.assertEqual(list(Path(tmp).iterdir()), [])
