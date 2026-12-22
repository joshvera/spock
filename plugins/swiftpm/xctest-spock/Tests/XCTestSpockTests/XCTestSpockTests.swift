import Foundation
import Logging
import SpockLogging
import SpockTrace
import XCTest
import XCTestSpock

final class XCTestSpockTests: XCTestCase {
    private struct WarehouseState: Encodable, Sendable {
        let free: Int
        let held: Int
    }

    private struct Warehouse {
        var free: Int
        var held: Int = 0
        let dropCredit: Bool
        var logger: Logger?

        init(free: Int, dropCredit: Bool = false, logger: Logger? = nil) {
            self.free = free
            self.dropCredit = dropCredit
            self.logger = logger
            logger?.info(
                "init",
                metadata: [
                    "free": .stringConvertible(free),
                    "held": .stringConvertible(held),
                ]
            )
        }

        var snapshot: WarehouseState { WarehouseState(free: free, held: held) }

        mutating func reserve() {
            free -= 1
            held += 1
            logger?.info(
                "reserve",
                metadata: [
                    "free": .stringConvertible(free),
                    "held": .stringConvertible(held),
                ]
            )
        }

        mutating func cancel() {
            held -= 1
            if !dropCredit { free += 1 }
            logger?.info(
                "cancel",
                metadata: [
                    "free": .stringConvertible(free),
                    "held": .stringConvertible(held),
                ]
            )
        }
    }

    private var specPath: String {
        URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent()
            .deletingLastPathComponent()
            .deletingLastPathComponent()
            .appendingPathComponent("examples/stock_ledger/spec/stock_ledger.spock")
            .path
    }

    // MARK: - XCTestCase.spockExpect + teardown auto-check

    func testSpockExpectConformsViaSwiftLog() {
        let rec = spockExpect(specPath, model: "conserved")

        var w = Warehouse(free: 2, logger: rec.logger(label: "warehouse"))
        w.reserve()
        w.cancel()
    }

    func testSpockExpectPartialOptOut() {
        let rec = spockExpect(specPath, model: "conserved", partial: true)

        var w = Warehouse(free: 2, logger: rec.logger(label: "warehouse"))
        w.reserve()
    }

    func testSpockExpectActionOnlyMode() {
        let rec = spockExpect(
            specPath,
            model: "conserved",
            initialState: WarehouseState(free: 2, held: 0),
            fields: false
        )
        rec.step("reserve")
        rec.step("cancel")
    }

    func testSpockExpectPreSeededInitialState() {
        let rec = spockExpect(
            specPath,
            model: "conserved",
            initialState: WarehouseState(free: 2, held: 0)
        )
        rec.step("reserve", state: WarehouseState(free: 1, held: 1))
        rec.step("cancel", state: WarehouseState(free: 2, held: 0))
    }

    // MARK: - Scoped withRecorder (sync & async + @TaskLocal)

    func testWithRecorderSyncAndTaskLocal() throws {
        let report = try SpockTrace.withRecorder(spec: specPath, model: "conserved") { _ in
            SpockTrace.emitInit(WarehouseState(free: 2, held: 0))
            SpockTrace.emitStep("reserve", state: WarehouseState(free: 1, held: 1))
            SpockTrace.emitStep("cancel", state: WarehouseState(free: 2, held: 0))
        }
        XCTAssertTrue(report.matches)
        XCTAssertEqual(report.matched, 3)
        XCTAssertEqual(report.states, 3)

        // Inline partial opt-out works identically to spockExpect.
        let partialReport = try SpockTrace.withRecorder(spec: specPath, model: "conserved", partial: true) { rec in
            rec.recordInit(WarehouseState(free: 2, held: 0))
            rec.step("reserve", state: WarehouseState(free: 1, held: 1))
        }
        XCTAssertTrue(partialReport.matches)
    }

    func testExplicitCheckPreventsDoubleTeardownCheck() throws {
        let rec = spockExpect(specPath, model: "conserved")
        rec.recordInit(WarehouseState(free: 2, held: 0))
        rec.step("reserve", state: WarehouseState(free: 1, held: 1))
        // Intentionally diverge, inspect report explicitly, and confirm teardown won't fail the test.
        rec.step("cancel", state: WarehouseState(free: 1, held: 0))
        let report = try rec.check()
        XCTAssertEqual(report.outcome, .diverges(line: 3))
        XCTAssertTrue(rec.hasBeenChecked)
    }

    func testSwiftLogCoerceScalarStrings() {
        let rec = spockExpect(specPath, model: "conserved")
        let log = rec.logger(label: "interp", coerceScalarStrings: true)
        log.info("init", metadata: ["free": "2", "held": "0"])
        log.info("reserve", metadata: ["free": "1", "held": "1"])
        log.info("cancel", metadata: ["free": "2", "held": "0"])
    }

    func testWithRecorderAsyncAndTaskLocal() async throws {
        let report = try await SpockTrace.withRecorder(spec: specPath, model: "conserved") { _ in
            SpockTrace.emitInit(WarehouseState(free: 2, held: 0))
            await Task.yield()
            SpockTrace.emitStep("reserve", state: WarehouseState(free: 1, held: 1))
            await Task.yield()
            SpockTrace.emitStep("cancel", state: WarehouseState(free: 2, held: 0))
        }
        XCTAssertTrue(report.matches)
        XCTAssertEqual(report.matched, 3)
    }

    // MARK: - Strict defaults & rich failure diagnostics

    func testHealthyRunConformsWithCoverageTracker() throws {
        var w = Warehouse(free: 2)
        let trace = try Trace(initialState: w.snapshot)
        w.reserve()
        try trace.step("reserve", state: w.snapshot, args: [])
        w.cancel()
        try trace.step("cancel", state: w.snapshot, args: [])

        let tracker = CoverageTracker()
        let report = XCTAssertConformsToSpec(
            trace,
            spec: specPath,
            model: "conserved",
            options: ExpectOptions(coverage: tracker)
        )
        XCTAssertEqual(report?.matched, 3)
        XCTAssertEqual(report?.states, 3)
        XCTAssertSpockCoverage(tracker)
    }

    func testDroppedCreditDivergesWithRichDiagnostics() throws {
        var w = Warehouse(free: 2, dropCredit: true)
        let trace = try Trace(initialState: w.snapshot)
        w.reserve()
        try trace.step("reserve", state: w.snapshot, args: [])
        w.cancel()
        try trace.step("cancel", state: w.snapshot, args: [])

        let report = try SpockTrace.check(trace, spec: specPath, options: Options(model: "conserved"))
        XCTAssertEqual(report.exitCode, 14)
        XCTAssertEqual(report.outcome, .diverges(line: 3))
        XCTAssertEqual(report.matched, 2)
        XCTAssertFalse(report.misses.isEmpty)
        XCTAssertEqual(report.behavior.count, 2)

        let summary = report.summary
        XCTAssertTrue(summary.contains("why:"), "expected why: block in summary:\n\(summary)")
        XCTAssertTrue(summary.contains("free: spec expects 2, observed 1"), "expected diff in summary:\n\(summary)")
        XCTAssertTrue(summary.contains("trace:"), "expected trace: block in summary:\n\(summary)")
        XCTAssertTrue(summary.contains("diverges here"), "expected diverges marker in summary:\n\(summary)")

        XCTAssertThrowsError(
            try SpockTrace.assertConforms(trace, spec: specPath, model: "conserved")
        ) { error in
            guard let conf = error as? SpockConformanceError else {
                return XCTFail("expected SpockConformanceError, got \(error)")
            }
            XCTAssertTrue(conf.message.contains("why:"))
        }
    }

    func testLostUnitExpectDoesNotMaskInvariantViolation() throws {
        var w = Warehouse(free: 2, dropCredit: true)
        let trace = try Trace(initialState: w.snapshot)
        w.reserve()
        try trace.step("reserve", state: w.snapshot, args: [])
        w.cancel()
        try trace.step("cancel", state: w.snapshot, args: [])

        let report = try SpockTrace.check(trace, spec: specPath, options: Options(model: "lost_unit"))
        XCTAssertEqual(report.exitCode, 12)
        guard case .invariant(let name, let line) = report.outcome else {
            return XCTFail("expected invariant violation, got \(report.outcome)")
        }
        XCTAssertEqual(name, "State::conservation")
        XCTAssertEqual(line, 3)

        let summary = report.summary
        XCTAssertTrue(summary.contains("trace:"), "expected trace: block in summary:\n\(summary)")
        XCTAssertTrue(summary.contains("<-- invariant violated"), "expected invariant marker:\n\(summary)")
    }

    func testStrictCoverageGateFailureIncludesHint() throws {
        let recorder = SpockRecorder(spec: specPath, options: ExpectOptions(model: "conserved"))
        recorder.recordInit(WarehouseState(free: 2, held: 0))
        recorder.step("reserve", state: WarehouseState(free: 1, held: 1))

        let report = try recorder.check()
        XCTAssertEqual(report.exitCode, 16)
        guard case .coverage(let errors) = report.outcome else {
            return XCTFail("expected coverage failure, got \(report.outcome)")
        }
        XCTAssertFalse(errors.isEmpty)
        let summary = report.summary
        XCTAssertTrue(summary.contains("coverage errors:"), summary)
        XCTAssertTrue(summary.contains("hint:"), summary)
        XCTAssertTrue(summary.contains("partial: true"), summary)
    }

    // MARK: - SwiftLog value semantics, prose mapper & sanitization

    func testSwiftLogHandlerValueSemanticsAndCustomMapper() throws {
        let recorder = SpockRecorder(spec: specPath, options: ExpectOptions(model: "conserved"))
        var logger1 = recorder.logger(label: "svc", level: .debug) { rec in
            switch rec.message {
            case "Ledger booted":
                return .initState(rec.jsonMetadata)
            case "Reserved one unit":
                return .step(action: "reserve", state: rec.jsonMetadata)
            case "Canceled reservation":
                return .step(action: "cancel", state: rec.jsonMetadata)
            default:
                return nil
            }
        }
        logger1[metadataKey: "ignored"] = nil

        var logger2 = logger1
        logger2.logLevel = .error
        logger2[metadataKey: "extra"] = "only-on-2"

        XCTAssertEqual(logger1.logLevel, .debug)
        XCTAssertEqual(logger2.logLevel, .error)
        XCTAssertNil(logger1[metadataKey: "extra"])
        XCTAssertEqual(logger2[metadataKey: "extra"], "only-on-2")

        logger1.info("Unrelated noise that mapper ignores")
        logger1.info("Ledger booted", metadata: ["free": .stringConvertible(2), "held": .stringConvertible(0)])
        logger1.info("Reserved one unit", metadata: ["free": .stringConvertible(1), "held": .stringConvertible(1)])
        logger1.info("Canceled reservation", metadata: ["free": .stringConvertible(2), "held": .stringConvertible(0)])

        let report = try recorder.verify()
        XCTAssertTrue(report.matches)
    }

    func testJSONValueAutoSanitization() throws {
        let closure: () -> Void = {}
        let dict: [String: Any] = [
            "flag": true,
            "count": 42,
            "nan": Double.nan,
            "inf": Double.infinity,
            "closure": closure,
            "label": "ok",
            "nested": ["x": 1, "bad": Double.nan] as [String: Any],
        ]
        let sanitized = JSONValue.sanitizeDictionary(dict)
        XCTAssertEqual(sanitized["flag"], .bool(true))
        XCTAssertEqual(sanitized["count"], .int(42))
        XCTAssertEqual(sanitized["label"], .string("ok"))
        XCTAssertNil(sanitized["nan"])
        XCTAssertNil(sanitized["inf"])
        XCTAssertNil(sanitized["closure"])
        XCTAssertEqual(sanitized["nested"], .object(["x": .int(1)]))
    }

    func testConcurrentLoggersAreIsolatedAndThreadSafe() async throws {
        let spec = specPath
        try await withThrowingTaskGroup(of: Report.self) { group in
            for _ in 0..<8 {
                group.addTask {
                    try SpockTrace.withRecorder(spec: spec, model: "conserved") { rec in
                        var w = Warehouse(free: 2, logger: rec.logger(label: "parallel"))
                        w.reserve()
                        w.cancel()
                    }
                }
            }
            var completed = 0
            for try await report in group {
                XCTAssertTrue(report.matches)
                completed += 1
            }
            XCTAssertEqual(completed, 8)
        }
    }

    func testMissingBinaryThrowsProtocolError() throws {
        let trace = try Trace(initialState: WarehouseState(free: 2, held: 0))
        XCTAssertThrowsError(
            try SpockTrace.check(
                trace,
                spec: specPath,
                options: Options(model: "conserved", spockBin: "/nonexistent/spock-binary")
            )
        ) { error in
            XCTAssertTrue(error is SpockProtocolError)
        }
    }

    // MARK: - JSONValue Decodable, CoverageTracker 0-trace guard, daemon option, SpockDrive

    func testJSONValueCodableRoundTrip() throws {
        let raw = #"{"bTrue":true,"bFalse":false,"n":42,"d":1.5,"s":"hi","nilVal":null,"arr":[1,"a",true],"obj":{"k":0}}"#
        let decoded = try JSONDecoder().decode(JSONValue.self, from: Data(raw.utf8))
        guard let obj = decoded.objectValue else {
            return XCTFail("expected JSON object")
        }
        XCTAssertEqual(obj["bTrue"], .bool(true))
        XCTAssertEqual(obj["bFalse"], .bool(false))
        XCTAssertEqual(obj["bTrue"]?.boolValue, true)
        XCTAssertEqual(obj["n"], .int(42))
        XCTAssertEqual(obj["n"]?.intValue, 42)
        XCTAssertEqual(obj["d"], .double(1.5))
        XCTAssertEqual(obj["s"]?.stringValue, "hi")
        XCTAssertEqual(obj["nilVal"], .null)
        XCTAssertEqual(obj["arr"]?.arrayValue, [.int(1), .string("a"), .bool(true)])
        XCTAssertEqual(obj["obj"]?.objectValue?["k"]?.intValue, 0)

        let reencoded = try JSONEncoder().encode(decoded)
        let reparsed = try JSONDecoder().decode(JSONValue.self, from: reencoded)
        XCTAssertEqual(reparsed, decoded)
    }

    func testCoverageTrackerFailsWhenZeroTracesRecorded() {
        let tracker = CoverageTracker()
        let result = tracker.check(CoverageRequirement(requireAllActions: true, requireAllFields: true))
        XCTAssertFalse(result.ok)
        XCTAssertTrue(result.message.contains("no matching traces"))

        let explicitReq = tracker.check(CoverageRequirement(requireActions: ["reserve"]))
        XCTAssertFalse(explicitReq.ok)
        XCTAssertEqual(explicitReq.missingActions, ["reserve"])

        let emptyReq = tracker.check(CoverageRequirement())
        XCTAssertTrue(emptyReq.ok)
    }

    func testDaemonOptionPassedToSpockTrace() throws {
        let trace = try Trace(initialState: WarehouseState(free: 2, held: 0))
        try trace.step("reserve", state: WarehouseState(free: 1, held: 1))
        try trace.step("cancel", state: WarehouseState(free: 2, held: 0))

        let localReport = try SpockTrace.check(
            trace,
            spec: specPath,
            options: Options(model: "conserved", daemon: false)
        )
        XCTAssertTrue(localReport.matches)
    }

    func testSpockDriveProtocolLoop() throws {
        struct DriverState: Encodable {
            let free: Int
            let held: Int
            let lastArg: String?
        }

        struct TestLedgerDriver: SpockDriver {
            var free = 2
            var held = 0
            var seenContexts: [DriveResetContext] = []

            mutating func reset(_ context: DriveResetContext) throws -> DriverState {
                seenContexts.append(context)
                free = 2
                held = 0
                return DriverState(free: free, held: held, lastArg: nil)
            }

            mutating func step(_ action: String, args: [JSONValue]) throws -> DriverState {
                switch action {
                case "reserve":
                    free -= 1
                    held += 1
                    return DriverState(free: free, held: held, lastArg: args.first?.stringValue)
                case "cancel":
                    free += 1
                    held -= 1
                    return DriverState(free: free, held: held, lastArg: args.first?.stringValue)
                default:
                    throw SpockDriveError("unknown action: \(action)")
                }
            }
        }

        var driver = TestLedgerDriver()
        let inputs = [
            #"{"op":"reset","run":3,"seed":99,"faults":{"drop":true}}"#,
            #"{"op":"step","action":"State::reserve","args":["w1"]}"#,
            #"{"op":"step","action":"State::cancel","args":[]}"#,
            #"{"op":"step","action":"State::bogus","args":[]}"#,
            #"{"op":"unknown_op"}"#,
            #"not-json"#,
            #"{"op":"quit"}"#,
            #"{"op":"step","action":"State::reserve","args":[]}"#,
        ]
        var idx = 0
        var outputs: [String] = []

        SpockDrive.serve(
            driver: &driver,
            readLine: {
                guard idx < inputs.count else { return nil }
                defer { idx += 1 }
                return inputs[idx]
            },
            writeLine: { outputs.append($0) }
        )

        // Stops at quit (does not execute trailing step)
        XCTAssertEqual(outputs.count, 6)
        XCTAssertEqual(driver.seenContexts, [
            DriveResetContext(run: 3, seed: 99, faults: .object(["drop": .bool(true)])),
        ])

        let decodedOutputs = try outputs.map { try JSONDecoder().decode(JSONValue.self, from: Data($0.utf8)) }
        XCTAssertEqual(decodedOutputs[0], .object(["state": .object(["free": .int(2), "held": .int(0)])]))
        XCTAssertEqual(
            decodedOutputs[1],
            .object(["state": .object(["free": .int(1), "held": .int(1), "lastArg": .string("w1")])])
        )
        XCTAssertEqual(decodedOutputs[2], .object(["state": .object(["free": .int(2), "held": .int(0)])]))
        XCTAssertEqual(decodedOutputs[3], .object(["error": .string("unknown action: bogus")]))
        XCTAssertEqual(decodedOutputs[4], .object(["error": .string("unknown op: unknown_op")]))
        XCTAssertTrue(decodedOutputs[5].objectValue?["error"]?.stringValue?.contains("invalid JSON") == true)
    }

    func testSpockDstSdk() throws {
        let env = ["SPOCK_SEED": "42", "SPOCK_STEPS": "30", "SPOCK_FAULTS": #"{"crash":25,"drop":10}"#]
        XCTAssertEqual(DstEnv.seed(environment: env), 42)
        XCTAssertEqual(DstEnv.steps(environment: env), 30)
        XCTAssertEqual(DstEnv.faultPct("crash", environment: env), 25)
        XCTAssertEqual(DstEnv.faultPct("missing", environment: env), 0)
        XCTAssertTrue(DstEnv.isDst(environment: env))

        var rngA = DstRng(seed: 42)
        var rngB = DstRng(seed: 42)
        XCTAssertEqual(rngA.nextUInt64(), rngB.nextUInt64())
        var items = [1, 2, 3, 4, 5]
        rngA.shuffle(&items)
        XCTAssertEqual(Set(items), Set([1, 2, 3, 4, 5]))

        var lines: [String] = []
        let emitter = DstEmitter { lines.append($0) }
        try emitter.emitInit(WarehouseState(free: 2, held: 0))
        try emitter.emitStep("reserve", state: WarehouseState(free: 1, held: 1))
        XCTAssertEqual(lines.count, 2)
        XCTAssertTrue(lines[0].contains(#""free":2"#))
        XCTAssertTrue(lines[1].contains(#""action":"reserve""#))

        var seenOps: [String] = []
        let ctl = DstCtl { req in
            seenOps.append(req)
            if req.contains(#""op":"ping""#) {
                return #"{"ok":true,"host":"spock-dst-wasm","version":"0.18.0"}"#
            }
            if req.contains(#""op":"time.advance""#) {
                return #"{"ok":true,"wall_ms":100}"#
            }
            return #"{"ok":false,"error":"unsupported"}"#
        }
        let pong = try ctl.ping()
        XCTAssertEqual(pong["host"]?.stringValue, "spock-dst-wasm")
        let adv = try ctl.timeAdvance(ms: 100)
        XCTAssertEqual(adv["wall_ms"]?.intValue, 100)
        XCTAssertThrowsError(try ctl.vfsPowerLoss())
        XCTAssertEqual(seenOps.count, 3)
    }
}
