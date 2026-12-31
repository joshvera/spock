"""No checker binaries or network needed."""

import json
import unittest

if __package__:
    from .compare import classify
else:
    from compare import classify


REFERENCE = """Progress(2) at t: 3 states generated, 2 distinct states found, 0 states left on queue.
Model checking completed. No error has been found.
3,000 states generated, 2,000 distinct states found, 0 states left on queue.
The depth of the complete state graph search is 1,000.
Finished in 00s at (2026-12-28 10:00:00)
"""


def report(**fields):
    return json.dumps(
        dict(
            version=1,
            model="probe",
            outcome={"kind": "ok"},
            unchecked=[],
            trace=[],
            passed=True,
            expected="ok",
            expectation_matched=True,
            generated=3000,
            distinct=2000,
            depth=1000,
        )
        | fields
    )


class IndustryClassificationTests(unittest.TestCase):
    def assert_status(self, expected, *args, **kwargs):
        row = classify(*args, **kwargs)
        self.assertEqual(row["status"], expected, row)
        self.assertEqual(row["eligible"], expected == "clean-match")
        return row

    def test_success_requires_all_three_counts(self):
        row = self.assert_status("clean-match", 0, REFERENCE, 0, report())
        self.assertEqual(row["kind"], "ok")
        for field in ("generated", "distinct", "depth"):
            self.assertEqual(row[field], row["ref_" + field])
            self.assert_status(
                field + "-difference", 0, REFERENCE, 0, report(**{field: 2})
            )

    def test_success_message_is_not_enough(self):
        for text in (
            REFERENCE.split("3,000")[0],
            REFERENCE + REFERENCE,
            REFERENCE.replace("0 states left", "1 states left"),
            REFERENCE.replace("2,000", "2,0,0,0"),
            REFERENCE.replace("2,000", "1" * 4500),
            "Error: ran out of memory\n" + REFERENCE,
            "Error: invariant violation\n" + REFERENCE,
        ):
            self.assert_status("reference-incomplete", 0, text, 0, report())

    def test_limits_and_unchecked_obligations_never_count(self):
        for rc in (-9, 124):
            self.assert_status("reference-incomplete", rc, REFERENCE, 0, report())
            self.assert_status("check-incomplete", 0, REFERENCE, rc, report())
        limit = {"kind": "error", "message": "stopped after 200001 distinct states"}
        self.assert_status("check-incomplete", 0, REFERENCE, 150, report(outcome=limit))
        self.assert_status("unchecked", 0, REFERENCE, 0, report(unchecked=["P"]))
        self.assert_status(
            "evaluation-error-review", 75, "Error", 150, report(outcome={"kind": "error"})
        )
        for change in ({"passed": False}, {"expected": "deadlock"}, {"trace": [{}]}):
            self.assert_status("incomplete", 0, REFERENCE, 0, report(**change))

    def test_inconsistent_or_truncated_success_never_earns_timing_credit(self):
        for log in (REFERENCE.partition("Finished in")[0], REFERENCE + "truncated",
                    REFERENCE.replace("Finished in 00s", "Finished in NaN")):
            self.assert_status("reference-incomplete", 0, log, 0, report())
        for change in (dict(back_to=0), dict(back_step=None), dict(outcome={"kind": "ok", "name": "bad"})):
            self.assert_status("incomplete", 0, REFERENCE, 0, report(**change))
        for log in (report(spec="wrong.spock"), report(seconds=True), report(seconds=-1),
                    report(seconds=1.5).replace("1.5", "1e999")):
            self.assert_status("invalid-report", 0, REFERENCE, 0, log)

    def test_empty_graph_does_not_confirm_anything(self):
        empty = REFERENCE.replace("3,000", "0").replace("2,000", "0").replace("1,000", "0")
        self.assert_status("incomplete", 0, empty, 0, report(depth=0, generated=0, distinct=0))

    def test_ambiguous_or_invalid_reports_never_count(self):
        for text in (
            "",
            report() + "\n" + report(),
            report().replace('"version": 1', '"version": 0, "version": 1'),
            report(version=2),
            report(seconds=float("nan")),
            report(distinct=True),
            report(model="other"),
            report(outcome=None),
            report(outcome={"kind": []}),
        ):
            self.assert_status("invalid-report", 0, REFERENCE, 0, text)

    def test_gpu_fallback_note_does_not_hide_the_report(self):
        # v0.22 defaults GPU on. `spock check --json` then writes a stderr note
        # before the report. Merged logs must classify, not return invalid-report.
        note = json.dumps({
            "version": 1,
            "kind": "note",
            "spec": "probe.spock",
            "model": "probe",
            "message": (
                "spock: GPU ineligible (type Int does not have a finite GPU domain); "
                "falling back to CPU engine"
            ),
        })
        merged = note + "\n" + report() + "\n"
        row = self.assert_status("clean-match", 0, REFERENCE, 0, merged)
        self.assertEqual(row["distinct"], 2000)
        # The same note may follow the report if the two streams flush late.
        self.assert_status("clean-match", 0, REFERENCE, 0, report() + "\n" + note)
        self.assert_status("clean-match", 0, REFERENCE, 0, note + "\n" + note + report())
        # Raft MCCountPV5, the case that first showed the merged note.
        measured = REFERENCE.replace("3,000", "2,673,121").replace("2,000", "113,968").replace(
            "1,000", "21"
        )
        raft = note + "\n" + report(distinct=113968, generated=2673121, depth=21)
        row = self.assert_status("clean-match", 0, measured, 0, raft)
        self.assertEqual((row["distinct"], row["generated"], row["depth"]), (113968, 2673121, 21))
        bad = report(outcome={"kind": "invariant", "name": "State::safe"}, trace=[{}])
        self.assert_status("same-failure-class-review", 12, "Error", 12, note + "\n" + bad)
        diagnostic = json.dumps({
            "version": 1, "kind": "diagnostic", "spec": "probe.spock", "model": "probe",
            "message": "nope", "detail": "nope",
        })
        for text in (
            note,
            diagnostic + "\n" + report(),
            note + "\n" + report() + "\n" + report(),
            json.dumps({"version": True, "kind": "note", "spec": "p", "model": None, "message": "x"})
            + "\n" + report(),
            json.dumps({
                "version": 1, "kind": "note", "spec": "probe.spock", "model": "probe",
                "message": "x", "outcome": {"kind": "ok"},
            }) + "\n" + report(),
        ):
            self.assert_status("invalid-report", 0, REFERENCE, 0, text)

    def test_failures_require_separate_witness_review(self):
        bad = report(outcome={"kind": "invariant", "name": "State::safe"}, trace=[{}])
        self.assert_status("unexpected-status", 0, REFERENCE, 0, bad)
        self.assert_status("unexpected-violation", 0, REFERENCE, 12, bad)
        self.assert_status("unexpected-success", 12, "Error", 0, report())
        self.assert_status("unexpected-success", 75, "Error", 0, report())
        self.assert_status("different-failure", 11, "Error", 12, bad)
        row = self.assert_status("same-failure-class-review", 12, "Error", 12, bad)
        self.assertEqual(row["target"], "State::safe")
        self.assert_status(
            "missing-witness", 11, "Error", 11, report(outcome={"kind": "deadlock"})
        )

    def test_warned_runs_keep_counts_but_cannot_win(self):
        self.assert_status("warnings-review", 0, "Warning: view\n" + REFERENCE, 0, report())
        for header in ("*** Warnings: 2", "WARNINGS: 1", "Warning : duplicate symbol"):
            self.assert_status("warnings-review", 0, header + "\n" + REFERENCE, 0, report())
        row = self.assert_status(
            "warnings-review", 0, REFERENCE, 0, report(), migration="diagnostics: defaulted"
        )
        self.assertEqual(row["distinct"], 2000)
        self.assert_status("warnings-review", 0, REFERENCE, 0, report(), code="// TODO")


TRACE = r"""Error: Invariant NoLateCAS is violated.
Error: The behavior up to this point is:
State 1: <Initial predicate>
/\ wroteOnce = FALSE
/\ delta = -1
/\ phase = "idle"
/\ ids = {}
/\ history = <<>>

State 2: <Start line 4, col 2 to line 4, col 9 of module Toy>
/\ wroteOnce = TRUE
/\ delta = 0
/\ phase = "busy"
/\ ids = {1, 2}
/\ history = <<1, 2>>

State 3: <Stop line 5, col 2 to line 5, col 9 of module Toy>
/\ wroteOnce = TRUE
/\ delta = 1
/\ phase = "done"
/\ ids = {2}
/\ history = <<1, 2, 2>>

7 states generated, 5 distinct states found, 1 states left on queue.
The depth of the complete state graph search is 3.
Finished in 00s at (2026-12-28 10:00:00)
"""
SOURCE = """struct State {
    wrote_once: Bool, delta: -1..=1, phase: String, ids: Set<Int>, history: Seq<Int>,
}
impl State {
    action next(self) -> State { self }
    action tick(self) -> State { self }
}
model probe { invariants = [State::no_late_cas]; }
"""
CONFIG = "SPECIFICATION Spec\nINVARIANTS TypeOK NoLateCAS\n"


def failure(**overrides):
    path = [
        (None, False, -1, "idle", [], []),
        ("State::next", True, 0, "busy", [2, 1], [1, 2]),
        ("State::next", True, 1, "done", [2], [1, 2, 2]),
    ]
    frames = [
        dict(
            action=action,
            args=[],
            state=dict(wrote_once=wrote, delta=d, phase=phase, ids=ids, history=history),
        )
        for action, wrote, d, phase, ids, history in path
    ]
    fields = dict(
        outcome={"kind": "invariant", "name": "State::no_late_cas"},
        trace=frames,
        passed=False,
        expectation_matched=False,
        generated=7,
        distinct=5,
        depth=3,
    )
    return report(**(fields | overrides))


class WitnessTests(unittest.TestCase):
    def compare(self, ref=TRACE, check=None, rc=12, code=SOURCE, config=CONFIG, **opts):
        row = classify(rc, ref, rc, check or failure(), code=code, config=config, **opts)
        self.assertFalse(row["eligible"], row)
        return row

    def test_violation_in_the_first_initial_state_has_no_graph_summary(self):
        state = TRACE.split("<Initial predicate>\n")[1].split("\n\nState 2")[0]
        setup = "Computing initial states...\n"
        header = "Error: Invariant NoLateCAS is violated by the initial state:\n"
        final = "\n\nFinished in 00s at (2026-12-28 10:00:00)\n"
        ref = setup + header + state + final
        frame = json.loads(failure())["trace"][0]
        check = failure(trace=[frame], depth=1, distinct=1, generated=1)
        row = self.compare(ref, check)
        self.assertEqual(row["status"], "witness-match", row)
        self.assertEqual(row["ref_trace_length"], 1)
        self.assertNotIn("ref_generated", row)
        for text in (
            ref.replace(setup, ""), setup + ref, header + ref,
            ref.replace("NoLateCAS", "WrongName"),
            ref.replace("delta = -1", "delta = 1"),
            ref.replace("delta = -1", "delta = -1\n/\\ delta = -1"),
            ref.replace(final, ""), ref + "truncated", "Warning: invalid\n" + ref,
            "3 states generated, 2 distinct states found, 0 states left on queue.\n" + ref,
        ):
            self.assertEqual(self.compare(text, check)["status"], "same-failure-class-review")
        for override in (
            dict(depth=2), dict(generated=2), dict(passed=True),
            dict(trace=[frame, frame]), dict(trace=[frame | dict(action="State::tick")]),
        ):
            invalid = json.dumps(json.loads(check) | override)
            self.assertEqual(self.compare(ref, invalid)["status"], "same-failure-class-review")

    def test_early_failure_preserves_every_deferred_temporal_property(self):
        setup = "Implied-temporal checking--satisfiability problem has 3 branches.\n"
        cfg = CONFIG + "PROPERTY EventuallyDone\nPROPERTY MustRun\n"
        code = SOURCE.replace("    action tick", """    fn eventually_done() -> Temporal { always(done) }
    fn must_run() -> Temporal { eventually(run) }
    action tick""").replace(
            "model probe {", "model probe { properties = [State::eventually_done, State::must_run,];"
        )
        deferred = ["State::eventually_done", "State::must_run"]
        check = failure(unchecked=deferred)
        args = dict(ref=setup + TRACE, config=cfg, code=code, check=check)
        row = self.compare(**args)
        self.assertEqual(row["status"], "early-witness", row)
        self.assertEqual(row["unchecked"], deferred)
        self.assertEqual(row["ref_target"], "NoLateCAS")
        deadlock = TRACE.replace("Invariant NoLateCAS is violated", "Deadlock reached")
        row = self.compare(setup + deadlock, failure(
            unchecked=deferred, outcome={"kind": "deadlock"}
        ), 11, code, cfg)
        self.assertEqual(row["status"], "early-witness", row)
        for change in (
            dict(ref=TRACE),
            dict(ref=setup * 2 + TRACE),
            dict(ref=setup + "Finished checking temporal properties\n" + TRACE),
            dict(ref=setup + TRACE.replace('phase = "busy"', 'phase = "idle"')),
            dict(ref=setup + TRACE.replace("NoLateCAS", "MustRun")),
            dict(ref=setup + "Warning: incomplete\n" + TRACE),
            dict(code=code.replace("-> Temporal", "-> Bool")),
            dict(code=code.replace("properties =", "step_properties =")),
            dict(code=code.replace("State::must_run,", "")),
            dict(config=cfg + "PROPERTY More\n"),
            dict(config=cfg + "PROPERTY MustRun\n"),
            dict(config=CONFIG + "PROPERTY EventuallyDone\n\\* PROPERTY MustRun\n"),
            dict(check=failure(unchecked=deferred[:1])),
            dict(check=failure(unchecked=["State::no_late_cas", *deferred])),
            dict(check=failure(unchecked=[None, None])),
            dict(check=failure(unchecked=deferred, passed=True)),
            dict(check=failure(unchecked=deferred, trace=[])),
        ):
            row = self.compare(**(args | change))
            self.assertEqual(row["status"], "unchecked", change)

    def test_full_finite_witnesses_are_separate_from_benchmarks(self):
        row = self.compare()
        self.assertEqual(row["status"], "witness-match", row)
        self.assertEqual(row["ref_target"], "NoLateCAS")
        self.assertEqual(row["ref_trace_length"], row["trace_length"])
        deadlock = TRACE.replace("Invariant NoLateCAS is violated", "Deadlock reached")
        check = failure(outcome={"kind": "deadlock"})
        self.assertEqual(self.compare(deadlock, check, 11)["status"], "witness-match")
        row = self.compare(deadlock, check, 11, config=CONFIG + "CHECK_DEADLOCK FALSE")
        self.assertEqual(row["status"], "same-failure-class-review")

    def test_literal_print_repeated_after_the_trace(self):
        source = """---- MODULE Toy ----
EXTENDS TLC
Init == Print("starting", TRUE)
====
"""
        code = SOURCE.replace("impl State {", """impl State {
    action init() -> State {
        require {
            let _print_args = ("starting", true);
            _print_args.1
        };
    }""")
        output = '"starting"  TRUE\n' * 2
        prefix = "Computing initial states...\n" + output + "Finished computing initial states: 2\n"
        ref = prefix + TRACE.replace("7 states generated", output + "7 states generated")
        args = dict(ref=ref, source=source, code=code)
        self.assertEqual(self.compare(**args)["status"], "witness-match")
        for changes in (
            dict(source=""), dict(source=source.replace("Print", "\\* Print")),
            dict(code=SOURCE), dict(code=code.replace("true", "false")),
            dict(ref=ref.replace("starting", "other", 1)),
            dict(ref=ref.replace(output, "", 1)),
            dict(ref=ref.replace("7 states generated", '"another"  TRUE\n7 states generated')),
            dict(ref=ref.replace("7 states generated", "/\\ hidden = FALSE\n7 states generated")),
            dict(ref=ref.replace("7 states generated", "Warning: diagnostic\n7 states generated")),
            dict(ref=ref.replace("delta = 1", "delta = 2")),
        ):
            row = self.compare(**(args | changes))
            self.assertEqual(row["status"], "same-failure-class-review", changes)

    def test_all_values_names_and_types_must_match_even_in_middle_states(self):
        for old, new in (
            ("NoLateCAS", "Other"),
            ("delta = 0", "delta = 1"),
            ('phase = "busy"', 'phase = "Busy"'),
            ("<<1, 2>>", "<<2, 1>>"),
            ("{1, 2}", "{1, 1}"),
            ("wroteOnce = FALSE", "wroteOnce = 0"),
            ("wroteOnce = TRUE", "wrote_once = TRUE"),
            ("delta = 0", "delta = 0\n/\\ delta = 0"),
            ("delta = 0", "delta = 0\n/\\ hidden = FALSE"),
            ("/\\ delta = 0\n", ""),
            ("State 2:", "State 3:"),
            ("Initial predicate", "Stuttering"),
            ("State 2:", "...\nState 2:"),
            ("Finished in", "Warning: incomplete\nFinished in"),
            ("Finished in", "Truncated"),
        ):
            with self.subTest(change=new):
                row = self.compare(TRACE.replace(old, new, 1))
                self.assertEqual(row["status"], "same-failure-class-review", row)
        frames = json.loads(failure())["trace"]
        for change in (
            dict(trace=frames[:2]),
            dict(depth=4),
            dict(trace=frames[::-1]),
            dict(trace=[frames[0], {}, frames[2]]),
            dict(outcome={"kind": "invariant", "name": "State::different"}),
            dict(back_to=0),
            dict(passed=True),
        ):
            row = self.compare(check=failure(**change))
            self.assertEqual(row["status"], "same-failure-class-review", row)
        frames[1]["state"]["wrote_once"] = 1
        row = self.compare(check=failure(trace=frames))
        self.assertEqual(row["witness_review"], "state-value")

    def test_missing_properties_and_malformed_transitions_are_not_evidence(self):
        for opts in (
            dict(config='SPECIFICATION Spec\nCONSTANT S = "INVARIANT NoLateCAS"\n'),
            dict(config='SPECIFICATION Spec\nCONSTANT S = "oops\nINVARIANT NoLateCAS\n'),
            dict(code=SOURCE.replace("model probe", "model hidden")),
            dict(code=SOURCE.replace("action next", "action absent")),
            dict(code=SOURCE.replace("action next(self)", "action next(self, n: Int)")),
            dict(ref=TRACE.replace("1 states left", "6 states left")),
        ):
            self.assertEqual(self.compare(**opts)["status"], "same-failure-class-review")
        code = SOURCE.replace("action next(self)", "action next(self, n: Int)")
        frames = json.loads(failure())["trace"]
        for frame in frames[1:]:
            frame["args"] = [7]
        self.assertEqual(self.compare(check=failure(trace=frames), code=code)["status"], "witness-match")
        for change in (dict(args=[True]), dict(args=[7, 7]), dict(args=[None]),
                       dict(action="State::bogus"), dict(action="State::next\nbad")):
            bad = [frames[0], frames[1] | change, frames[2]]
            row = self.compare(check=failure(trace=bad), code=code)
            self.assertEqual(row["status"], "same-failure-class-review")

    def test_flat_records_use_every_declared_field_in_every_state(self):
        decl = "struct View { display_name: String, done: Bool, delta: Int, }\n"
        code = decl + SOURCE.replace("phase: String", "phase: View")
        frames = json.loads(failure())["trace"]
        ref = TRACE
        for frame in frames:
            s = frame["state"]
            label = s["phase"] + ", done |-> FALSE]"
            record = dict(display_name=label, done=s["wrote_once"], delta=s["delta"])
            ref = ref.replace(
                'phase = "' + s["phase"] + '"',
                'phase = [ delta |-> %d,\n  displayName |-> "%s", done |-> %s ]'
                % (record["delta"], label, str(record["done"]).upper()),
            )
            s["phase"] = record
        check = failure(trace=frames)
        self.assertEqual(self.compare(ref, check, code=code)["status"], "witness-match")
        for old, new in (
            ("delta |-> 0", "delta |-> 1"),
            ("delta |-> 0", "delta |-> FALSE"),
            ("delta |-> 0", "delta |-> 0, delta |-> 0"),
            ("delta |-> 0", "hidden |-> 0"),
            ("delta |-> 0,", ""),
            ("displayName", "display_name"),
            ("busy,", "busy ,"),
            ("TRUE ]", "TRUE ] extra"),
            ("TRUE ]", "TRUE, hidden |-> 0 ]"),
            ("TRUE ]", "1 ]"),
        ):
            with self.subTest(change=new):
                row = self.compare(ref.replace(old, new, 1), check, code=code)
                self.assertEqual(row["status"], "same-failure-class-review", row)
        for schema in (
            code.replace(decl, ""),
            decl + code,
            code.replace("done: Bool", "done: Int"),
            code.replace("done: Bool", "done: Bool, hidden: Bool"),
            code.replace("done: Bool", "done: Bool, done: Bool"),
        ):
            row = self.compare(ref, check, code=schema)
            self.assertEqual(row["status"], "same-failure-class-review", row)
        original = frames[1]["state"]["phase"]
        for bad in ({"delta": False}, {"done": 1}, {"hidden": 1}):
            frames[1]["state"]["phase"] = original | bad
            row = self.compare(ref, failure(trace=frames), code=code)
            self.assertEqual(row["status"], "same-failure-class-review", row)

    def test_leading_license_comment_cannot_supply_or_hide_configuration(self):
        banner = "(*\nCopyright (C) Example\nSPDX-License-Identifier: Apache-2.0\n*)\n"
        row = self.compare(config=banner + CONFIG)
        self.assertEqual(row["status"], "witness-match")
        for cfg in (
            "(* INVARIANT NoLateCAS *)\nSPECIFICATION Spec",
            banner + CONFIG + "CONSTANT S <- Small",
            banner + "VIEW Private\n" + CONFIG,
            "(* nested (*\n*)\n" + CONFIG,
            "(* without end\n" + CONFIG,
            "(* inline *)" + CONFIG,
            CONFIG + "(* inline *)",
        ):
            row = self.compare(config=cfg)
            self.assertEqual(row["status"], "same-failure-class-review")

    def test_uncertain_or_unchecked_witnesses_remain_unconfirmed(self):
        for opts in (
            dict(config=""),
            dict(config=CONFIG + "SYMMETRY Permutations"),
            dict(config=CONFIG + "VIEW Project"),
            dict(config=CONFIG + "ALIAS SomeAlias"),
            dict(config=CONFIG + "INVARIANT NoLateCas"),
            dict(config=CONFIG + "CONSTANT S <- Small"),
            dict(code=""),
            dict(code=SOURCE.replace("State::no_late_cas", "State::other")),
            dict(code=SOURCE.replace("String", "Phase")),
            dict(code=SOURCE.replace("ids:", "hidden: Bool, ids:")),
            dict(code=SOURCE.replace("Set<Int>", "Seq<Int>")),
            dict(migration="diagnostics: defaulted"),
            dict(migration="optimizations:\n  - string-set enums: synthesized 1"),
        ):
            self.assertEqual(self.compare(**opts)["status"], "same-failure-class-review")
        warned = self.compare("*** Warnings: 2\n" + TRACE)
        self.assertEqual(warned["witness_review"], "diagnostics")
        self.assertEqual(self.compare(check=failure(unchecked=["P"]))["status"], "unchecked")
        temporal = failure(outcome={"kind": "property", "name": "State::no_late_cas"})
        self.assertEqual(self.compare(check=temporal, rc=13)["witness_review"], "temporal")


if __name__ == "__main__":
    unittest.main()
