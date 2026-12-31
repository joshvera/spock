"""Inventory tests need no Java installation, network or external repositories."""

import csv
import tempfile
import unittest
from collections import Counter
from pathlib import Path

from .inventory import HEADER, MANIFEST, inventory, verify


class ExternalTests(unittest.TestCase):
    def test_pinned_inventory(self):
        with MANIFEST.open(encoding="utf-8") as manifest:
            self.assertEqual(manifest.readline().rstrip(), HEADER)
            manifest.seek(0)
            rows = list(csv.DictReader(manifest, delimiter="\t"))
        suites = Counter(row["suite"] for row in rows)
        self.assertEqual(suites, {"test-model.tlc": 434, "Examples": 194})
        self.assertEqual(len({row["id"] for row in rows}), 628)
        self.assertEqual(len({row["module"] for row in rows}), 600)
        self.assertEqual(len({row["config"] for row in rows}), 628)
        self.assertEqual(sum("-simulate" in row["args"] for row in rows), 3)
        self.assertEqual(sum("-generate" in row["args"] for row in rows), 3)
        self.assertEqual(sum(bool(row["options"]) for row in rows), 2)
        nested = 0
        for row in rows:
            root = Path(row["root"])
            work = Path(row["module"]).parent
            nested += work != root
            for name in ("module", "config"):
                path = Path(row[name])
                self.assertFalse(path.is_absolute() or ".." in path.parts)
                self.assertTrue(path.is_relative_to(root))
        self.assertEqual(nested, 27)

    def test_preserves_nested_models_and_options(self):
        with tempfile.TemporaryDirectory() as tmp:
            examples = Path(tmp)
            root = examples / "specifications/Example"
            work = root / "Model_1"
            work.mkdir(parents=True)
            (work / "M.tla").touch()
            (work / "Alt.cfg").touch()
            line = (
                f"ex_alt\t{root}\t{work}\ttlc2.TLC\t-Dexample=true\t"
                "-simulate num=5 -config Alt.cfg M.tla"
            )
            rows, tables = inventory([line], examples, examples)
            self.assertEqual(tables["Examples"], [line])
            self.assertEqual(
                rows[1],
                "Examples\tex_alt\tspecifications/Example\t"
                "specifications/Example/Model_1/M.tla\t"
                "specifications/Example/Model_1/Alt.cfg\t-Dexample=true\t"
                "-simulate num=5 -config Alt.cfg M.tla",
            )
            with self.assertRaisesRegex(ValueError, "duplicate model"):
                inventory([line, line], examples, examples)

    def test_rejects_mode_change_at_constant_model_count(self):
        rows = MANIFEST.read_text(encoding="utf-8").splitlines()
        changed = [row.replace("-simulate", "-generate") for row in rows]
        with self.assertRaisesRegex(ValueError, "selection differs"):
            verify(changed)
