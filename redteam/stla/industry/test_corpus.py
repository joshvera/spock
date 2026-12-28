import tempfile
from pathlib import Path
import unittest

from corpus import cases, read_manifest, verify
from run import summarize
from runner import key, populate, relative


class IndustryInputs(unittest.TestCase):
    def test_pinned_corpus(self):
        verify()
        manifest = read_manifest()
        rows = list(cases(manifest))
        self.assertEqual(len(manifest), 60)
        self.assertEqual(len(rows), 1714)
        self.assertEqual(len({key(c) for c in rows}), len(rows))
        self.assertEqual({c["project"] for c in rows}, manifest.keys())
        self.assertEqual(sum(manifest[c["project"]]["vendored"] for c in rows), 1230)

    def test_unsafe_paths(self):
        for name in ("", ".", "../x", "/y", "a/../c", "a//b", "a\\b", "a/-arg"):
            with self.assertRaises(ValueError):
                relative(name)

    def test_rejects_modified_sources(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "p").mkdir()
            (root / "p/File.tla").write_text("modified")
            case = dict(project="p", module="File.tla", config="File.cfg",
                        files={"File.tla": "wrong", "File.cfg": "wrong"})
            with self.assertRaisesRegex(ValueError, "mismatch"):
                populate(case, root, root)

    def test_performance_gate(self):
        good = dict(eligible=True, distinct=5, generated=8, depth=2,
                    reference_ns=15, check_ns=4, migrate_ns=3, end_to_end_ns=7)
        rows = [dict(good, check_ns=99), good, good, dict(good, check_ns=5)]
        self.assertEqual(summarize(rows)["check_ns"], dict(median=4, low=4, high=5))
        self.assertFalse(summarize(rows[1:]))
        self.assertFalse(summarize([dict(good, eligible=False), *rows[1:]]))
        self.assertFalse(summarize([*rows, dict(good, distinct=7)]))


if __name__ == "__main__":
    unittest.main()
