"""A PlusCal parser warning is isolated only after a second pair of exact runs."""
from hashlib import sha256
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from compare import classify
from controls import _inert_algorithm, pluscal_control
from test_controls import CLEAN, CONFIG, ORIGINAL, PROGRAM, SOURCE

ALGORITHM = r"""(*--algorithm Example
begin skip; end algorithm;*)
\* BEGIN TRANSLATION
Init == x = 0
\* END TRANSLATION
"""
PARSE = "Parsing file /tmp/Example.tla\n"
WARNING = "Warning: symbols were renamed.\n"


class PlusCalControlTests(unittest.TestCase):
    def test_only_neutralizes_marker_inside_comment(self):
        original = ALGORITHM.encode()
        variant = _inert_algorithm(original)
        self.assertEqual(variant, original.replace(b"--", b"  ", 1))
        for bad in (original * 2, b"\\* " + original,
                    original.replace(b"*)", b""), original.replace(b"skip", b"(* nested *)"),
                    original.replace(b"BEGIN TRANSLATION", b"untranslated"),
                    original.replace(b"END TRANSLATION", b"")):
            self.assertIsNone(_inert_algorithm(bad))

    def check(self, *, reference=PARSE + WARNING + CLEAN, captured=PARSE + CLEAN,
              migration="", program=PROGRAM, check=ORIGINAL):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "p").mkdir()
            model = dict(code=PROGRAM, config=CONFIG, source=SOURCE, migration="")
            original = classify(0, reference, 0, ORIGINAL, **model)
            files = {}
            for path, value in [("Example.tla", ALGORITHM), ("Test.tla", SOURCE), ("Test.cfg", CONFIG)]:
                (root / "p" / path).write_text(value)
                files[path] = sha256(value.encode()).hexdigest()
            case = dict(module="Test.tla", config="Test.cfg", project="p", files=files)

            def execute(item, staging, tool, command, *args, **kwargs):
                content = (staging / "p/Example.tla").read_bytes()
                self.assertEqual(content, _inert_algorithm(ALGORITHM.encode()))
                self.assertEqual(sha256(content).hexdigest(), item["files"]["Example.tla"])
                self.assertEqual((staging / "p/Test.tla").read_text(), SOURCE)
                self.assertEqual((staging / "p/Test.cfg").read_text(), CONFIG)
                if command == "migrate":
                    return 0, 0, migration, program
                self.assertEqual(command, "check")
                return 0, 0, check, None

            with patch("controls.execute", side_effect=execute):
                result = pluscal_control(case, root, Path("spock"), 10, original, reference,
                                         model, captured=captured)
            self.assertEqual((root / "p/Example.tla").read_text(), ALGORITHM)
            return result

    def test_requires_one_rename_and_unchanged_import_and_graph(self):
        self.assertTrue(self.check())
        for change in (
            dict(reference=PARSE + WARNING * 2 + CLEAN),
            dict(reference=PARSE + "Warning: other issue.\n" + CLEAN),
            dict(reference=PARSE.replace("Example", "Unknown") + WARNING + CLEAN),
            dict(reference=PARSE + CLEAN),
            dict(captured=PARSE + WARNING + CLEAN),
            dict(captured=CLEAN),
            dict(captured=PARSE + CLEAN.replace("2 states", "3 states")),
            dict(migration="diagnostics: incomplete"),
            dict(program=PROGRAM + "\n"),
            dict(check="{}"),
        ):
            with self.subTest(change=change):
                self.assertFalse(self.check(**change))
