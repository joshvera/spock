"""Offline coverage and provenance checks for the pinned sTLA+ corpus."""

import io
import tarfile
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import upstream
from cases import materialize
from run import discover


class UpstreamTests(unittest.TestCase):
    def test_snapshot_inventory(self):
        with upstream.source() as (root, revision):
            self.assertEqual(revision, upstream.REVISION)
            self.assertEqual(len(list(root.rglob("*.tla"))), 798)
            files = list(discover(root))
            self.assertEqual(len(files), 790)
            self.assertEqual(len({row["id"] for row in files}), 790)
            self.assertTrue(all(row["excluded"] is None for row in files))

            cases = materialize(root, root / "inline")
            self.assertEqual(len(cases), 1889)
            self.assertEqual(len({row["id"] for row in cases}), 1889)
            self.assertEqual(sum(row["excluded"] is None for row in cases), 1682)
        self.assertFalse(root.exists())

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
