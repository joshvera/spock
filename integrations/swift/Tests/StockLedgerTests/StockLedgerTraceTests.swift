import Foundation
import XCTest
@testable import StockLedger

final class StockLedgerTraceTests: XCTestCase {
    private var checker: SpockTrace!

    override func setUpWithError() throws {
        let binary = try XCTUnwrap(
            ProcessInfo.processInfo.environment["SPOCK_BIN"],
            "Set SPOCK_BIN to an absolute path to the spock executable"
        )
        let root = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
        checker = SpockTrace(
            executable: URL(fileURLWithPath: binary),
            spec: root.appendingPathComponent("Specs/stock_ledger.spock")
        )
    }

    func testHealthyReserveCancelMatches() throws {
        var warehouse = Warehouse(capacity: 2)
        // Optional red demonstration: this makes the ordinary positive test fail.
        if ProcessInfo.processInfo.environment["INJECT_DROPPED_CREDIT"] == "1" {
            warehouse.injectDroppedCredit()
        }
        try assertMatches(observeReserveThenCancel(&warehouse))
    }

    func testDroppedCreditCancelDiverges() throws {
        var warehouse = Warehouse(capacity: 2)
        warehouse.injectDroppedCredit()
        let recorder = try observeReserveThenCancel(&warehouse)
        let actual = warehouse.observed()
        XCTAssertNotEqual(actual.free + actual.held, warehouse.capacity)

        let verdict = try checker.check(recorder)
        XCTAssertEqual(verdict.status, 14)
        XCTAssertEqual(verdict.report.outcome.kind, .diverges)
        XCTAssertEqual(verdict.report.outcome.line, 3)
        XCTAssertEqual(verdict.report.states, 3)
        XCTAssertEqual(verdict.report.matched, 2)
    }

    func testRepairedImplementationMatchesAgain() throws {
        var warehouse = Warehouse(capacity: 2)
        warehouse.injectDroppedCredit()
        warehouse.repairCancellation()
        // A new run and recorder, not a rewritten prefix of a failed attempt.
        try assertMatches(observeReserveThenCancel(&warehouse))
    }

    func testInterleavedAttemptsDoNotShareRecorders() throws {
        var healthy = Warehouse(capacity: 2)
        var faulty = Warehouse(capacity: 2, cancelCredit: .dropped)
        var healthyTrace = TraceRecorder(reading: healthy)
        var faultyTrace = TraceRecorder(reading: faulty)

        try healthy.reserve()
        healthyTrace.record(.reserve, of: healthy)
        let frozenHealthy = try healthyTrace.ndjson()
        try faulty.reserve()
        faultyTrace.record(.reserve, of: faulty)
        try faulty.cancel()
        faultyTrace.record(.cancel, of: faulty)
        XCTAssertEqual(try healthyTrace.ndjson(), frozenHealthy)
        XCTAssertEqual(healthyTrace.lineCount, 2)
        XCTAssertEqual(faultyTrace.lineCount, 3)
        let frozenFaulty = try faultyTrace.ndjson()
        try healthy.cancel()
        healthyTrace.record(.cancel, of: healthy)
        XCTAssertEqual(try faultyTrace.ndjson(), frozenFaulty)

        let bad = try checker.check(faultyTrace)
        XCTAssertEqual(bad.status, 14)
        XCTAssertEqual(bad.report.outcome.kind, .diverges)
        XCTAssertEqual(bad.report.outcome.line, 3)
        try assertMatches(healthyTrace)
    }

    func testExpectDoesNotTurnAnInvariantViolationIntoAPass() throws {
        var warehouse = Warehouse(capacity: 2, cancelCredit: .dropped)
        let trace = try observeReserveThenCancel(&warehouse)
        // The copied spec's lost_unit expects conservation to fail in model
        // tests. Trace still returns the actual violation, not a passing grade.
        let verdict = try checker.check(trace, model: "lost_unit")
        XCTAssertEqual(verdict.status, 12)
        XCTAssertEqual(verdict.report.outcome.kind, .invariant)
        XCTAssertEqual(verdict.report.outcome.name, "State::conservation")
        XCTAssertEqual(verdict.report.outcome.line, 3)
    }

    func testRecorderSnapshotsActualReads() throws {
        var warehouse = Warehouse(capacity: 2)
        let initialRead = warehouse.observed()
        var recorder = TraceRecorder(reading: warehouse)
        try warehouse.reserve()
        XCTAssertEqual(recorder.states, [initialRead])
        recorder.record(.reserve, of: warehouse)
        let reservedRead = warehouse.observed()
        try warehouse.cancel()
        XCTAssertEqual(recorder.states, [initialRead, reservedRead])
        recorder.record(.cancel, of: warehouse)
        XCTAssertEqual(recorder.states.last, warehouse.observed())

        let lines = try recorder.ndjson().split(separator: 0x0A)
        let initial = try XCTUnwrap(
            JSONSerialization.jsonObject(with: Data(lines[0])) as? [String: Any]
        )
        let step = try XCTUnwrap(
            JSONSerialization.jsonObject(with: Data(lines[1])) as? [String: Any]
        )
        XCTAssertEqual(Set(initial.keys), ["state"])
        XCTAssertEqual(Set(step.keys), ["action", "args", "state"])
        XCTAssertEqual(step["action"] as? String, "reserve")
        XCTAssertEqual((step["args"] as? [Any])?.count, 0)
        let state = try XCTUnwrap(step["state"] as? [String: Int])
        XCTAssertEqual(state, ["free": reservedRead.free, "held": reservedRead.held])
    }

    func testMissingBinaryIsNotDivergence() throws {
        var warehouse = Warehouse(capacity: 2)
        let trace = try observeReserveThenCancel(&warehouse)
        let missing = SpockTrace(
            executable: URL(fileURLWithPath: "/nonexistent/spock-swift-fixture"),
            spec: checker.spec
        )
        XCTAssertThrowsError(try missing.check(trace))
    }

    func testMissingSpecIsCheckerErrorNotDivergence() throws {
        var warehouse = Warehouse(capacity: 2)
        let trace = try observeReserveThenCancel(&warehouse)
        let missing = SpockTrace(
            executable: checker.executable,
            spec: URL(fileURLWithPath: "/nonexistent/stock_ledger.spock")
        )
        let verdict = try missing.check(trace)
        XCTAssertEqual(verdict.status, 150)
        XCTAssertEqual(verdict.report.outcome.kind, .error)
    }

    private func observeReserveThenCancel(_ warehouse: inout Warehouse) throws -> TraceRecorder {
        var recorder = TraceRecorder(reading: warehouse)
        try warehouse.reserve()
        recorder.record(.reserve, of: warehouse)
        try warehouse.cancel()
        recorder.record(.cancel, of: warehouse)
        return recorder
    }

    private func assertMatches(
        _ recorder: TraceRecorder, file: StaticString = #filePath, line: UInt = #line
    ) throws {
        let verdict = try checker.check(recorder)
        XCTAssertEqual(verdict.status, 0, file: file, line: line)
        XCTAssertEqual(verdict.report.outcome.kind, .matches, file: file, line: line)
        XCTAssertEqual(verdict.report.states, recorder.lineCount, file: file, line: line)
        XCTAssertEqual(verdict.report.matched, recorder.lineCount, file: file, line: line)
    }
}
