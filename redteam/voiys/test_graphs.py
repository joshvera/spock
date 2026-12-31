import json
from hashlib import sha256
from pathlib import Path
import tempfile
import unittest

from graphs import index
from reference import closed_graph, graph_config, REVISION


class GraphTests(unittest.TestCase):
    def test_remove_only_observers_even_with_multiline_lists(self):
        original = ('INIT Init NEXT Next\n'
                    'INVARIANTS Good\n  AlsoGood\n'
                    'CONSTRAINT Keep ACTION_CONSTRAINT Step\n'
                    'PROPERTY Live SYMMETRY Perm VIEW See\n'
                    'CHECK_DEADLOCK FALSE\n')
        self.assertEqual(graph_config(original),
                         'INIT Init NEXT Next\n'
                         'CONSTRAINT Keep ACTION_CONSTRAINT Step\n'
                         'SYMMETRY Perm VIEW See\n'
                         'CHECK_DEADLOCK FALSE\n')

    def test_string_and_comment_keywords_are_inert(self):
        prefix = ('SPECIFICATION Spec \\* INVARIANT hidden\n'
                  'CONSTANTS s = "PROPERTY" t = "NEXT"\n'
                  '(* INVARIANT (* PROPERTY *) ignored *)\n')
        self.assertEqual(graph_config(prefix + "PROPERTIES A B\n"), prefix)
        self.assertEqual(graph_config(prefix), prefix)
        for unsafe in ['CONSTANTS t = "OPEN', 'NEXT Next (*', '*)']:
            with self.assertRaises(ValueError):
                graph_config(unsafe)

    def test_reference_success_does_not_override_a_truncated_export(self):
        with tempfile.TemporaryDirectory() as root:
            path = Path(root) / "states.dot"
            for contents in (b"", b"12 -> 34", b"header\n}\n", b"x" * (2**20 - 4) + b"}\n}\n"):
                path.write_bytes(contents)
                self.assertFalse(closed_graph(path, 1))
            for suffix in (b"", b"\n"):
                path.write_bytes(b"header\n}\n}" + suffix)
                self.assertTrue(closed_graph(path, 1))

    def test_ambiguous_or_incomplete_run_cannot_be_compared(self):
        with tempfile.TemporaryDirectory() as root:
            directory = Path(root)
            path = directory / "results.jsonl"
            meta = dict(revision=REVISION, pairs=2)
            (directory / "run.json").write_text(json.dumps(meta))
            row = dict(pair="x", id=sha256(b"x").hexdigest()[:16])
            for rows in [[row], [row, row], [row, dict(pair="y", id="wrong")]]:
                path.write_text("".join(json.dumps(r) + "\n" for r in rows))
                with self.assertRaises(ValueError):
                    index(directory)
