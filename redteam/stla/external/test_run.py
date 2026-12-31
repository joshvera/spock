"""Runner tests use temporary models and sample output. No binaries required."""

import csv
import json
import tempfile
import unittest
from collections import Counter
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch
from zipfile import ZipFile

from . import inventory, run


class ExternalRunnerTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        base = Path(directory.name)
        self.opts = SimpleNamespace(
            examples=base, output=base / "out", deps=base,
            reference=base / "reference", spock=base / "spock",
        )
        self.opts.output.mkdir()
        self.row = dict(
            suite="Examples", id="ex_A_Model_Alt.cfg", root="specifications/A",
            module="specifications/A/Model/M.tla", config="specifications/A/Model/Alt.cfg",
            options="", mode="exhaustive",
            args="-workers 1 -fp 0 -seed 1 -lncheck final -config Alt.cfg M.tla",
        )
        self.root = base / self.row["root"]
        (self.root / "Model").mkdir(parents=True)
        (self.root / "Dependency.tla").write_text("original")
        (base / self.row["module"]).write_text("---- MODULE M ----\n====\n")
        (base / self.row["config"]).write_text("INIT Init\nNEXT Next\n")

    def test_all_commands_validated_and_non_exhaustive_cases_never_run(self):
        with inventory.MANIFEST.open(encoding="utf-8") as manifest:
            rows = list(csv.DictReader(manifest, delimiter="\t"))
        counts = Counter(run.mode(row) for row in rows)
        self.assertEqual(counts, {"exhaustive": 622, "simulate": 3, "generate": 3})
        with patch.object(run, "run_stage") as stage:
            for row in rows:
                mode = run.mode(row)
                if mode != "exhaustive":
                    result = run.run_one(self.opts, dict(row, mode=mode))
                    self.assertEqual(result["status"], "excluded-" + mode)
                    self.assertFalse(result["eligible"])
            stage.assert_not_called()

    def test_reject_unexpected_options_paths_and_commands(self):
        for change in (
            dict(id="../oops"), dict(root="/tmp"), dict(module="specifications/A/../M.tla"),
            dict(config="specifications/A/Model/-x.cfg"), dict(options="-Dunknown=true"),
            dict(options=run.CDOT + " -Xmx2g"), dict(args=self.row["args"] + " extra"),
            dict(args=self.row["args"].replace("Alt.cfg", "Other.cfg")),
        ):
            with self.subTest(change=change), self.assertRaises(ValueError):
                run.mode(self.row | change)

    def test_nested_reference_uses_private_root_and_pinned_options(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            cmd = run.command(self.opts, dict(self.row, options=run.CDOT), "stla", root)
            self.assertIn("--unshare-all", cmd)
            self.assertIn("--clearenv", cmd)
            self.assertIn("--as=4294967296", cmd)
            self.assertIn("--fsize=16777216", cmd)
            self.assertEqual(cmd[cmd.index("--chdir") + 1], Path("/tmp/model/Model"))
            self.assertEqual(cmd[cmd.index("tlc") + 1:], ["-noTE", *self.row["args"].split()])
            self.assertEqual(cmd.count(run.CDOT), 1)
            (root / "model/Dependency.tla").write_text("changed")
            self.assertEqual((self.root / "Dependency.tla").read_text(), "original")
            self.assertTrue((root / "model/Model/Alt.cfg").is_file())

    def test_spock_receives_exact_inputs_and_no_reference_flags(self):
        row = dict(self.row, options=run.CDOT)
        migrate = run.command(self.opts, row, "migrate", self.opts.output)
        self.assertEqual(migrate[migrate.index("--chdir") + 1], Path("/source/Model"))
        self.assertEqual(migrate[-6:], ["M.tla", "Alt.cfg", "--model", "probe", "-o", "/tmp/probe.spock"])
        check = run.command(self.opts, row, "check", self.opts.output)
        for flag in ("--no-config", "--ignore-expect", "--exact", "--no-cache"):
            self.assertIn(flag, check)
        for cmd in (migrate, check):
            self.assertNotIn(run.CDOT, cmd)
            self.assertIn("--as=2147483648", cmd)

    def test_current_import_diagnostics_retry_only_matching_module_files(self):
        log = "error: Consensus imports Sets: Sets.tla: No such file or directory (os error 2)"
        self.assertEqual(run.missing_module(log), "Sets.tla")
        self.assertEqual(run.missing_module(log.replace("Consensus", "Spec!Consensus")), "Sets.tla")
        for other in (
            log.replace("Sets.tla", "Other.tla"),
            log.replace("Sets", "../Sets"),
            log.replace("No such file or directory", "Permission denied"),
            log.replace("error:", "warning:"),
        ):
            with self.subTest(other=other):
                self.assertIsNone(run.missing_module(other))

    def test_supply_only_missing_pinned_sources(self):
        log = "error: Consensus: EXTENDS Sets: Sets.tla: No such file or directory (os error 2)"
        self.assertEqual(run.missing_module(log), "Sets.tla")
        self.assertIsNone(run.missing_module(log.replace("Sets.tla", "../Sets.tla")))
        self.assertIsNone(run.missing_module(log.replace("Sets.tla", "Other.tla")))
        deps = self.opts.deps
        (deps / "tlapm/library").mkdir(parents=True)
        (deps / "tlapm/library/Sets.tla").write_bytes(b"lemma")
        (deps / "community").mkdir()
        with ZipFile(deps / "community/modules.jar", "w") as jar:
            jar.writestr("Graphs.tla", "graph")
        with tempfile.TemporaryDirectory() as tmp:
            row = dict(self.row, libraries=["Sets.tla", "Graphs.tla"])
            run.command(self.opts, row, "migrate", Path(tmp))
            staged = Path(tmp) / "model/Model"
            self.assertEqual((staged / "Sets.tla").read_bytes(), b"lemma")
            self.assertEqual((staged / "Graphs.tla").read_bytes(), b"graph")
            self.assertFalse((self.root / "Model/Sets.tla").exists())
            self.assertIsNone(run.library_module(deps, "Missing.tla"))
            with self.assertRaises(ValueError):
                run.library_module(deps, "../Missing.tla")

    def test_failed_import_never_checks_or_claims_reference_success(self):
        with patch.object(run, "run_stage", side_effect=[
            (1, 1, "typecheck errors (2):\n", None), (0, 2, "", None)
        ]) as stage:
            result = run.run_one(self.opts, self.row)
        self.assertEqual([call.args[2] for call in stage.call_args_list], ["migrate", "stla"])
        self.assertEqual(result["status"], "import-typecheck")
        self.assertFalse(result["eligible"])

    def test_only_complete_matching_searches_are_eligible(self):
        reference = (
            "Model checking completed. No error has been found.\n"
            "3 states generated, 2 distinct states found, 0 states left on queue.\n"
            "The depth of the complete state graph search is 2.\n"
            "Finished in 00s at (2026-12-28 10:00:00)\n"
        )
        report = dict(
            version=1, model="probe", outcome={"kind": "ok"}, trace=[], unchecked=[],
            passed=True, expected="ok", expectation_matched=True, generated=3, distinct=2, depth=2,
        )
        for status, rc, changes, migration in (
            ("clean-match", 0, {}, ""),
            ("warnings-review", 0, {}, "diagnostics:\n"),
            ("unexpected-success", 75, {}, ""),
            ("reference-incomplete", 124, {}, ""),
            ("generated-difference", 0, {"generated": 2}, ""),
            ("unchecked", 0, {"unchecked": ["Live"]}, ""),
        ):
            stages = [(0, 1, migration), (0, 2, json.dumps(report | changes)),
                      (rc, 3, reference if rc == 0 else "Error: no next actions\n")]
            row = dict(self.row, id="ex_" + status)
            with self.subTest(status=status), patch.object(
                run, "run_stage", side_effect=[(*stage, "model probe {}") for stage in stages],
            ):
                result = run.run_one(self.opts, row)
                self.assertEqual(result["status"], status)
                self.assertEqual(result["eligible"], status == "clean-match")
