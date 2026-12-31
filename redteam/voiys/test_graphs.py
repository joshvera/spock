import json
from hashlib import sha256
from pathlib import Path
import tempfile
import unittest

from layouts import grade_diff
from graphs import index, verify, verify_reference
from reference import closed_graph, graph_config, REVISION
from runner import file_limit_mib


class GraphTests(unittest.TestCase):
    def test_large_output_limit_is_only_for_sandboxed_dot_exports(self):
        dot = ["tlc", "-dump", "dot", "graph.dot", "-config", "model.cfg"]
        self.assertEqual(file_limit_mib(dot, 4096, spock=False, sandbox=True), 4096)
        for limit in (True, 0, -1, 4097, 2.0):
            with self.assertRaises(ValueError):
                file_limit_mib(dot, limit, spock=False, sandbox=True)
        for args, spock, sandbox in [
            (dot, True, True), (dot, False, False), (["tlc"], False, True),
            (["-dump", "json", "graph.dot"], False, True),
            (["-dump", "dot", "trace.dot"], False, True),
        ]:
            with self.assertRaises(ValueError):
                file_limit_mib(args, 1025, spock=spock, sandbox=sandbox)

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

    def test_inputs_and_completion_are_bound_to_the_export(self):
        with tempfile.TemporaryDirectory() as root:
            directory = Path(root)
            log = ("Model checking completed. No error has been found.\n"
                   "3 states generated, 2 distinct states found, 0 states left on queue.\n")
            files = {"graph.dot.gz": b"graph", "graph.cfg": b"NEXT Step", "reference.log": log.encode()}
            ref = dict(generated=3, distinct=2, rc=0, artifacts={})
            for name, data in files.items():
                (directory / name).write_bytes(data)
                ref["artifacts"][name] = sha256(data).hexdigest()
            verify_reference(directory, ref)
            for bad in [dict(rc=1), dict(distinct=3), dict(generated=4), dict(artifacts={})]:
                with self.assertRaises(ValueError):
                    verify_reference(directory, {**ref, **bad})
            for name, original in files.items():
                (directory / name).write_bytes(b"changed")
                with self.assertRaises(ValueError):
                    verify_reference(directory, ref)
                (directory / name).write_bytes(original)
            with self.assertRaises(ValueError):
                verify(directory, ref, ("probe.spock", "migration.log"))
            for invalid in ["", log * 2, log.replace("0 states left", "1 states left")]:
                (directory / "reference.log").write_text(invalid)
                ref["artifacts"]["reference.log"] = sha256(invalid.encode()).hexdigest()
                with self.assertRaises(ValueError):
                    verify_reference(directory, ref)

    def test_only_complete_successful_diff_can_report_identity(self):
        row = dict(rc=0, status="no-comparison")
        model = dict(model="probe")
        side = dict(truncated=False, states=2)
        report = dict(verdict="identical", a=model, b=model, behaviour=dict(a=side, b=side))
        text = json.dumps(report)
        self.assertEqual(grade_diff(row, text)["status"], "identical")
        self.assertEqual(grade_diff(dict(row, rc=124), text)["status"], "no-comparison")
        for value in [None, {}, dict(report, a=dict(model="other")), dict(report, verdict=[])]:
            self.assertEqual(grade_diff(row, json.dumps(value)), row)
        for status in (dict(states=True), dict(states=0), dict(states=-1),
                       dict(truncated=True), dict(truncated=None)):
            bad = dict(report, behaviour=dict(a=side, b=dict(side, **status)))
            self.assertEqual(grade_diff(row, json.dumps(bad))["status"], "incomplete")
