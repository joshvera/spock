"""A filtered successor relation alone cannot certify a deadlock."""

import json
import unittest

from compare import classify
from deadlock_replay import DeadlockPath, wrapper
from replay import confirmed, invariant_wrapper, projection, replay_status
from test_replay import TRACE, LOG, MODEL


MODULE = r"""---- MODULE Test ----
EXTENDS Naturals
VARIABLES x, input
vars == <<x, input>>
Spec == Init /\ [][Advance \/ Retreat]_vars /\ Fairness
====
"""
CONFIG = "CONSTANTS N = 3\nSPECIFICATION Spec\nINVARIANT Safe\n"
PATH = DeadlockPath("(x = 0)", "(x = 1)")


class DeadlockReplayTests(unittest.TestCase):
    def test_invariant_filter_is_a_strict_restriction_of_the_original_steps(self):
        src = MODULE.replace("Spec ==", "Pick == CHOOSE i \\in {1}: TRUE\nSpec ==")
        text, cfg = invariant_wrapper(src, CONFIG, PATH.allowed)
        self.assertIn("SpockWitnessStep == (Advance \\/ Retreat) /\\ SpockWitnessFilter'", text)
        self.assertIn("[SpockWitnessStep]_vars /\\ Fairness", text)
        self.assertIn("SpockWitnessInit == Init /\\ SpockWitnessFilter", text)
        self.assertIn("INVARIANT Safe", cfg)
        self.assertNotIn("UNCHANGED", text)
        self.assertIsNone(wrapper(src, CONFIG, PATH))
        self.assertIsNone(invariant_wrapper(src, CONFIG, PATH))
        self.assertIsNone(invariant_wrapper(src, CONFIG + "VIEW Project", PATH.allowed))
        self.assertIsNone(invariant_wrapper(src.replace("Init /", "X /"), CONFIG, PATH.allowed))

    def test_keep_terminal_successors_and_stutter_elsewhere(self):
        text, cfg = wrapper(MODULE, CONFIG, PATH)
        self.assertEqual(cfg, CONFIG.replace("SPECIFICATION Spec", "SPECIFICATION SpockWitnessSpec"))
        self.assertIn("SpockWitnessTerminal == (x = 1)", text)
        self.assertIn(r"SpockWitnessInit == Init /\ SpockWitnessFilter", text)
        self.assertIn(r"IF SpockWitnessTerminal THEN (Advance \/ Retreat)", text)
        self.assertIn(r"ELSE (((Advance \/ Retreat) /\ SpockWitnessFilter') \/ UNCHANGED vars)", text)
        self.assertIn(r"SpockWitnessInit /\ [][SpockWitnessStep]_vars /\ Fairness", text)
        self.assertNotIn("CONSTRAINT", cfg)

    def test_reject_redefinitions_projections_and_incomplete_specifications(self):
        for config in (
            CONFIG + "CONSTRAINT OnlySomeStates",
            CONFIG + "ACTION_CONSTRAINT HideSomeEdges",
            CONFIG + "VIEW SomeView",
            CONFIG + "SYMMETRY SomeSymmetry",
            CONFIG + "CONSTANT N <- Smaller",
            CONFIG + "SPECIFICATION Spec",
            CONFIG.replace("SPECIFICATION", "\\* SPECIFICATION"),
            CONFIG.replace("SPECIFICATION Spec", "SPECIFICATION Other"),
        ):
            self.assertIsNone(wrapper(MODULE, config, PATH), config)
        for source in (
            MODULE.replace("Init /", "Other /"),
            MODULE.replace("input>>", "x>>"),
            MODULE.replace("vars ==", "notvars =="),
            MODULE.replace("Advance", "SpockWitnessStep"),
            MODULE.replace("Advance", "Advance(x)"),
            MODULE.replace("Advance", "RandomElement"),
            MODULE.replace("====", "Spec == Init\n===="),
            MODULE.replace("====", "  /\\ MoreFairness\n===="),
        ):
            self.assertIsNone(wrapper(source, CONFIG, PATH), source)

    def test_only_full_replayed_deadlock_paths_count(self):
        ref = TRACE.replace("Invariant Safe is violated", "Deadlock reached")
        alternate = "Semantic processing of module SpockWitnessReplay\n" + ref.replace('"left"', '"right"')
        report = json.loads(LOG)
        report["outcome"] = {"kind": "deadlock"}
        check = json.dumps(report)
        model = MODEL | dict(config=CONFIG, source=MODULE)
        original = classify(11, ref, 11, check, **model)
        self.assertEqual(replay_status(original), "replayed-deadlock")
        proposal = projection(original, check, ref, **model)
        self.assertIsInstance(proposal, DeadlockPath)
        self.assertIn("x = 1", proposal.terminal)
        self.assertTrue(confirmed(original, 11, alternate, 11, check, **model))
        for log in (ref, alternate.replace('"right"', '"left"', 1),
                    alternate.replace("Deadlock reached", "Invariant Safe is violated"),
                    alternate.replace("SpockWitnessReplay", "WrongModule")):
            self.assertFalse(confirmed(original, 11, log, 11, check, **model))
        self.assertFalse(confirmed(original, 12, alternate, 11, check, **model))
        self.assertFalse(confirmed(original, 11, alternate, 11, check, **MODEL))
        self.assertFalse(original["eligible"])


class InitialReplayTests(unittest.TestCase):
    def test_only_the_first_state_restricts_the_original_behavior(self):
        from deadlock_replay import restrict_initial

        path = DeadlockPath("(x = 0)\n  \\/ (x = 1)", "(x = 1)")
        for cfg, op in [(CONFIG, "Spec"), ("INIT\nMC_Init\nNEXT\nNext\n", "MC_Init")]:
            body, edited = restrict_initial(cfg, path)
            self.assertEqual(body, f"SpockWitnessStart == {op} /\\ (x = 0)\n")
            self.assertEqual(edited, cfg.replace(op, "SpockWitnessStart"))

    def test_refuse_ambiguous_or_projected_configs(self):
        from deadlock_replay import restrict_initial

        for extra in ["INIT Other", "NEXT Next", "SYMMETRY G", "VIEW V", "ALIAS A",
                      "CONSTRAINT P", "SPECIFICATION Other", "CONSTANT SpockWitnessStart = 0"]:
            self.assertIsNone(restrict_initial(CONFIG + extra, PATH))
        self.assertIsNone(restrict_initial("INIT I", PATH))
