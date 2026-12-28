import Foundation

/// Low-level options configuring a `spock trace` subprocess invocation.
/// For test assertions with strict coverage defaults enabled automatically,
/// prefer `ExpectOptions`, `SpockTrace.withRecorder`, or `XCTestCase.spockExpect`.
public struct Options: Sendable {
    public var model: String?
    public var root: String?
    public var spockBin: String?
    public var maxStates: Int?
    public var timeoutSeconds: TimeInterval
    public var requireAllActions: Bool
    public var requireActions: [String]
    public var requireAllFields: Bool
    public var requireFields: [String]
    public var maxStutters: Int?
    public var coverage: CoverageTracker?
    /// Controls `spockd` daemon usage: `true` passes `--daemon`, `false` passes `--no-daemon`, `nil` uses CLI default.
    public var daemon: Bool?
    /// Optional `spockd` Unix domain socket path (`--socket <PATH>`).
    public var socket: String?

    public init(
        model: String? = nil,
        root: String? = nil,
        spockBin: String? = nil,
        maxStates: Int? = nil,
        timeoutSeconds: TimeInterval = 30,
        requireAllActions: Bool = false,
        requireActions: [String] = [],
        requireAllFields: Bool = false,
        requireFields: [String] = [],
        maxStutters: Int? = nil,
        coverage: CoverageTracker? = nil,
        daemon: Bool? = nil,
        socket: String? = nil
    ) {
        self.model = model
        self.root = root
        self.spockBin = spockBin
        self.maxStates = maxStates
        self.timeoutSeconds = timeoutSeconds
        self.requireAllActions = requireAllActions
        self.requireActions = requireActions
        self.requireAllFields = requireAllFields
        self.requireFields = requireFields
        self.maxStutters = maxStutters
        self.coverage = coverage
        self.daemon = daemon
        self.socket = socket
    }
}

public enum SpockTrace {
    private static let maxStdoutBytes = 4 * 1024 * 1024
    private static let maxStderrBytes = 64 * 1024

    /// Task-local active recorder bound by `withRecorder`.
    /// Safe across parallel Swift `Task`s and structured concurrency hierarchies.
    @TaskLocal
    public static var current: SpockRecorder?

    /// Emits an initial state to the active task-local recorder, if any (no-op otherwise).
    public static func emitInit<S: Encodable>(_ state: S) {
        current?.recordInit(state)
    }

    /// Emits an initial state dictionary to the active task-local recorder, if any.
    public static func emitInit(_ state: [String: JSONValue]) {
        current?.recordInit(state)
    }

    /// Emits a step to the active task-local recorder, if any (no-op otherwise).
    public static func emitStep<S: Encodable>(
        _ action: String,
        state: S,
        args: [JSONValue]? = nil
    ) {
        current?.step(action, state: state, args: args)
    }

    /// Emits a step with a dictionary state to the active task-local recorder, if any.
    public static func emitStep(
        _ action: String,
        state: [String: JSONValue] = [:],
        args: [JSONValue]? = nil
    ) {
        current?.step(action, state: state, args: args)
    }

    /// Emits an unlabeled observation to the active task-local recorder, if any.
    public static func emitObserve<S: Encodable>(_ state: S) {
        current?.observe(state)
    }

    /// Runs `body` with a scoped `SpockRecorder` bound to `SpockTrace.current`,
    /// automatically verifying conformance with strict coverage defaults when `body` returns.
    /// Works directly with Swift Testing (`@Test`), XCTest, and standalone executables.
    @discardableResult
    public static func withRecorder(
        spec: String,
        model: String? = nil,
        options: ExpectOptions = ExpectOptions(),
        _ body: (SpockRecorder) throws -> Void
    ) throws -> Report {
        var opts = options
        if let model { opts.model = model }
        let recorder = SpockRecorder(spec: spec, options: opts)
        try $current.withValue(recorder) {
            try body(recorder)
        }
        return try recorder.verify()
    }

    /// Convenience overload of `withRecorder` with inline keyword parameters.
    @discardableResult
    public static func withRecorder(
        spec: String,
        model: String? = nil,
        partial: Bool = false,
        fields: Bool = true,
        requireActions: [String] = [],
        requireFields: [String] = [],
        maxStutters: Int? = nil,
        coverage: CoverageTracker? = nil,
        root: String? = nil,
        spockBin: String? = nil,
        maxStates: Int? = nil,
        timeoutSeconds: TimeInterval = 30,
        daemon: Bool? = nil,
        socket: String? = nil,
        _ body: (SpockRecorder) throws -> Void
    ) throws -> Report {
        let opts = ExpectOptions(
            model: model,
            root: root,
            spockBin: spockBin,
            maxStates: maxStates,
            timeoutSeconds: timeoutSeconds,
            partial: partial,
            fields: fields,
            requireActions: requireActions,
            requireFields: requireFields,
            maxStutters: maxStutters,
            coverage: coverage,
            daemon: daemon,
            socket: socket
        )
        return try withRecorder(spec: spec, options: opts, body)
    }

    /// Async overload of `withRecorder` for Swift concurrency (`async/await`, actors, `TaskGroup`).
    @discardableResult
    public static func withRecorder(
        spec: String,
        model: String? = nil,
        options: ExpectOptions = ExpectOptions(),
        _ body: (SpockRecorder) async throws -> Void
    ) async throws -> Report {
        var opts = options
        if let model { opts.model = model }
        let recorder = SpockRecorder(spec: spec, options: opts)
        try await $current.withValue(recorder) {
            try await body(recorder)
        }
        return try recorder.verify()
    }

    /// Async convenience overload of `withRecorder` with inline keyword parameters.
    @discardableResult
    public static func withRecorder(
        spec: String,
        model: String? = nil,
        partial: Bool = false,
        fields: Bool = true,
        requireActions: [String] = [],
        requireFields: [String] = [],
        maxStutters: Int? = nil,
        coverage: CoverageTracker? = nil,
        root: String? = nil,
        spockBin: String? = nil,
        maxStates: Int? = nil,
        timeoutSeconds: TimeInterval = 30,
        daemon: Bool? = nil,
        socket: String? = nil,
        _ body: (SpockRecorder) async throws -> Void
    ) async throws -> Report {
        let opts = ExpectOptions(
            model: model,
            root: root,
            spockBin: spockBin,
            maxStates: maxStates,
            timeoutSeconds: timeoutSeconds,
            partial: partial,
            fields: fields,
            requireActions: requireActions,
            requireFields: requireFields,
            maxStutters: maxStutters,
            coverage: coverage,
            daemon: daemon,
            socket: socket
        )
        return try await withRecorder(spec: spec, options: opts, body)
    }

    public static func findBinary(explicit: String? = nil) throws -> URL {
        let candidate = explicit ?? ProcessInfo.processInfo.environment["SPOCK_BIN"]
        let fm = FileManager.default
        if let candidate, !candidate.isEmpty {
            let expanded = (candidate as NSString).expandingTildeInPath
            let url = URL(fileURLWithPath: expanded).standardizedFileURL
            guard fm.isExecutableFile(atPath: url.path) else {
                throw SpockProtocolError("spock binary not found or not executable: \(url.path)")
            }
            return url
        }
        let pathEnv = ProcessInfo.processInfo.environment["PATH"] ?? ""
        for dir in pathEnv.split(separator: ":") {
            let full = "\(dir)/spock"
            if fm.isExecutableFile(atPath: full) {
                return URL(fileURLWithPath: full)
            }
        }
        throw SpockProtocolError(
            "spock binary not found (install spock-cli, put `spock` on PATH, or set SPOCK_BIN)"
        )
    }

    /// Runs `spock trace` on `trace` against `spec` with explicit `Options`.
    public static func check(
        _ trace: Trace,
        spec: String,
        options: Options = Options()
    ) throws -> Report {
        let ndjson = try trace.ndjson()
        return try checkNDJSON(ndjson, spec: spec, options: options)
    }

    /// Runs `spock trace` on raw NDJSON text against `spec` with explicit `Options`.
    public static func checkNDJSON(
        _ ndjson: String,
        spec: String,
        options: Options = Options()
    ) throws -> Report {
        guard !ndjson.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else {
            throw SpockProtocolError("cannot check an empty trace")
        }
        let bin = try findBinary(explicit: options.spockBin)
        let specURL = URL(fileURLWithPath: (spec as NSString).expandingTildeInPath).standardizedFileURL
        var args = ["trace", specURL.path, "-"]
        if let model = options.model, !model.isEmpty {
            args.append(contentsOf: ["--model", model])
        }
        if let root = options.root, !root.isEmpty {
            args.append(contentsOf: ["--root", URL(fileURLWithPath: root).standardizedFileURL.path])
        }
        if let maxStates = options.maxStates {
            args.append(contentsOf: ["--max-states", String(maxStates)])
        }
        if options.requireAllActions {
            args.append("--require-all-actions")
        }
        if !options.requireActions.isEmpty {
            args.append(contentsOf: ["--require-actions", options.requireActions.joined(separator: ",")])
        }
        if options.requireAllFields {
            args.append("--require-all-fields")
        }
        if !options.requireFields.isEmpty {
            args.append(contentsOf: ["--require-fields", options.requireFields.joined(separator: ",")])
        }
        if let maxStutters = options.maxStutters {
            args.append(contentsOf: ["--max-stutters", String(maxStutters)])
        }
        if let daemon = options.daemon {
            args.append(daemon ? "--daemon" : "--no-daemon")
        }
        if let socket = options.socket, !socket.isEmpty {
            args.append(contentsOf: ["--socket", (socket as NSString).expandingTildeInPath])
        }
        args.append("--json")

        let (stdout, stderr, exitCode) = try runSubprocess(
            bin: bin,
            args: args,
            stdinData: Data(ndjson.utf8),
            timeout: options.timeoutSeconds
        )
        let report = try parseReport(
            stdout: stdout,
            stderr: stderr,
            exitCode: exitCode,
            expectedModel: options.model
        )
        if report.matches, let tracker = options.coverage {
            tracker.record(report)
        }
        return report
    }

    /// Asserts that `trace` conforms to `spec` using explicit `Options`.
    @discardableResult
    public static func assertConforms(
        _ trace: Trace,
        spec: String,
        options: Options
    ) throws -> Report {
        let report = try check(trace, spec: spec, options: options)
        guard report.matches else {
            throw SpockConformanceError(message: report.summary, report: report)
        }
        return report
    }

    /// Asserts that `trace` conforms to `spec` using strict coverage defaults
    /// (`requireAllActions = true`, `requireAllFields = true`, `maxStutters = 0`).
    @discardableResult
    public static func assertConforms(
        _ trace: Trace,
        spec: String,
        model: String? = nil,
        options: ExpectOptions = ExpectOptions()
    ) throws -> Report {
        var opts = options
        if let model { opts.model = model }
        return try assertConforms(trace, spec: spec, options: opts.resolvedOptions())
    }

    private static func runSubprocess(
        bin: URL,
        args: [String],
        stdinData: Data,
        timeout: TimeInterval
    ) throws -> (Data, Data, Int32) {
        let proc = Process()
        proc.executableURL = bin
        proc.arguments = args
        var env = ProcessInfo.processInfo.environment
        env["NO_COLOR"] = "1"
        proc.environment = env

        let stdinPipe = Pipe()
        let stdoutPipe = Pipe()
        let stderrPipe = Pipe()
        proc.standardInput = stdinPipe
        proc.standardOutput = stdoutPipe
        proc.standardError = stderrPipe

        let done = DispatchSemaphore(value: 0)
        proc.terminationHandler = { _ in done.signal() }

        do {
            try proc.run()
        } catch {
            throw SpockProtocolError("failed to spawn spock: \(error.localizedDescription)")
        }

        final class ReadBox: @unchecked Sendable {
            var data = Data()
            var exceeded = false
        }
        let outBox = ReadBox()
        let errBox = ReadBox()
        let group = DispatchGroup()

        group.enter()
        DispatchQueue.global(qos: .userInitiated).async {
            let (d, exceeded) = readBounded(stdoutPipe.fileHandleForReading, limit: maxStdoutBytes)
            outBox.data = d
            outBox.exceeded = exceeded
            group.leave()
        }
        group.enter()
        DispatchQueue.global(qos: .userInitiated).async {
            let (d, exceeded) = readBounded(stderrPipe.fileHandleForReading, limit: maxStderrBytes)
            errBox.data = d
            errBox.exceeded = exceeded
            group.leave()
        }

        do {
            try stdinPipe.fileHandleForWriting.write(contentsOf: stdinData)
        } catch {
            // Child may exit early on spec error; preserve its JSON report.
        }
        try? stdinPipe.fileHandleForWriting.close()

        let effectiveTimeout = timeout > 0 ? timeout : 30
        let waitResult = done.wait(timeout: .now() + effectiveTimeout)
        if waitResult == .timedOut {
            proc.terminate()
            throw SpockProtocolError("spock trace timed out after \(effectiveTimeout)s")
        }
        group.wait()

        if outBox.exceeded {
            throw SpockProtocolError("spock trace stdout exceeded \(maxStdoutBytes) bytes")
        }
        guard proc.terminationReason == .exit else {
            throw SpockProtocolError(
                "spock trace terminated abnormally",
                stderr: clip(errBox.data)
            )
        }
        return (outBox.data, errBox.data, proc.terminationStatus)
    }

    private static func readBounded(_ handle: FileHandle, limit: Int) -> (Data, Bool) {
        var acc = Data()
        while true {
            let chunk: Data
            do {
                guard let next = try handle.read(upToCount: 64 * 1024), !next.isEmpty else {
                    break
                }
                chunk = next
            } catch {
                break
            }
            if acc.count + chunk.count > limit {
                // Drain remaining bytes to avoid blocking the child process.
                while (try? handle.read(upToCount: 64 * 1024))?.isEmpty == false {}
                return (acc, true)
            }
            acc.append(chunk)
        }
        return (acc, false)
    }

    private static func clip(_ data: Data) -> String {
        let s = (String(data: data, encoding: .utf8) ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
        guard s.count > 512 else { return s }
        return String(s.prefix(512)) + "…"
    }

    private static func exitForKind(_ kind: String) -> Int32? {
        switch kind {
        case "matches": return 0
        case "invariant": return 12
        case "step_property": return 13
        case "diverges": return 14
        case "coverage", "gate_failed": return 16
        case "error": return 150
        default: return nil
        }
    }

    private static func parseReport(
        stdout: Data,
        stderr: Data,
        exitCode: Int32,
        expectedModel: String?
    ) throws -> Report {
        let stderrText = clip(stderr)
        let stdoutText = (String(data: stdout, encoding: .utf8) ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
        guard !stdoutText.isEmpty else {
            let suffix = stderrText.isEmpty ? "" : ": \(stderrText)"
            throw SpockProtocolError(
                "spock trace exited with status \(exitCode) and wrote no JSON report\(suffix)",
                exitCode: exitCode,
                stderr: stderrText
            )
        }
        let rawObj: Any
        do {
            rawObj = try JSONSerialization.jsonObject(with: Data(stdoutText.utf8), options: [])
        } catch {
            throw SpockProtocolError(
                "spock trace stdout is not valid JSON: \(error.localizedDescription)",
                exitCode: exitCode,
                stderr: stderrText
            )
        }
        guard let doc = rawObj as? [String: Any],
              let version = doc["version"] as? Int, (1...3).contains(version),
              let outcomeObj = doc["outcome"] as? [String: Any],
              let kind = outcomeObj["kind"] as? String else {
            throw SpockProtocolError(
                "spock trace report missing version 1..3 or outcome.kind",
                exitCode: exitCode,
                stderr: stderrText
            )
        }
        // A run past --max-states is an error with cause "budget", exit 20.
        let budget = kind == "error" && outcomeObj["cause"] as? String == "budget"
        guard let expectedExit = budget ? 20 : exitForKind(kind) else {
            throw SpockProtocolError("unknown outcome kind: \(kind)", exitCode: exitCode, stderr: stderrText)
        }
        guard exitCode == expectedExit else {
            throw SpockProtocolError(
                "exit \(exitCode) disagrees with outcome \(kind) (expected \(expectedExit))",
                exitCode: exitCode,
                stderr: stderrText
            )
        }
        let model = doc["model"] as? String
        if let expectedModel, !expectedModel.isEmpty, kind != "error", model != expectedModel {
            throw SpockProtocolError(
                "report model \(model ?? "nil") disagrees with requested \(expectedModel)",
                exitCode: exitCode,
                stderr: stderrText
            )
        }

        let outcome: Outcome
        switch kind {
        case "matches":
            outcome = .matches
        case "diverges":
            outcome = .diverges(line: outcomeObj["line"] as? Int ?? 0)
        case "invariant":
            outcome = .invariant(
                name: outcomeObj["name"] as? String ?? "",
                line: outcomeObj["line"] as? Int ?? 0
            )
        case "step_property":
            outcome = .stepProperty(
                name: outcomeObj["name"] as? String ?? "",
                line: outcomeObj["line"] as? Int ?? 0
            )
        case "coverage", "gate_failed":
            outcome = .coverage(errors: outcomeObj["errors"] as? [String] ?? [])
        case "error":
            outcome = .checkerError(message: outcomeObj["message"] as? String ?? "")
        default:
            throw SpockProtocolError("unknown outcome kind: \(kind)", exitCode: exitCode, stderr: stderrText)
        }

        let behavior = parseBehavior(doc["behavior"] as? [[String: Any]] ?? [])
        let misses = parseMisses(outcomeObj["misses"] as? [[String: Any]] ?? [])
        let location = parseLocation(outcomeObj["location"] as? [String: Any])

        var coverage: CoverageSummary?
        if let covObj = doc["coverage"] as? [String: Any] {
            coverage = CoverageSummary(
                actions: covObj["actions"] as? [String] ?? [],
                leafActions: covObj["leaf_actions"] as? [String] ?? [],
                missingActions: covObj["missing_actions"] as? [String] ?? [],
                observedFields: covObj["observed_fields"] as? [String] ?? [],
                specFields: covObj["spec_fields"] as? [String] ?? [],
                missingFields: covObj["missing_fields"] as? [String] ?? [],
                stutters: covObj["stutters"] as? Int ?? 0
            )
        }

        return Report(
            version: version,
            spec: doc["spec"] as? String ?? "",
            model: model,
            trace: doc["trace"] as? String ?? "",
            outcome: outcome,
            states: doc["states"] as? Int ?? 0,
            matched: doc["matched"] as? Int ?? 0,
            most: doc["most"] as? Int ?? 0,
            generated: UInt64(doc["generated"] as? Int ?? 0),
            seconds: doc["seconds"] as? Double ?? 0,
            behavior: behavior,
            misses: misses,
            location: location,
            coverage: coverage,
            exitCode: exitCode
        )
    }

    private static func parseLocation(_ raw: [String: Any]?) -> Location? {
        guard let raw, let file = raw["file"] as? String else { return nil }
        return Location(
            file: file,
            line: raw["line"] as? Int ?? 0,
            column: raw["column"] as? Int ?? 0
        )
    }

    private static func parseStep(_ raw: [String: Any]?) -> Step? {
        guard let raw else { return nil }
        let action = raw["action"] as? String
        let args = (raw["args"] as? [Any] ?? []).compactMap { JSONValue.fromJSONObject($0) }
        let state = raw["state"].flatMap { JSONValue.fromJSONObject($0) } ?? .object([:])
        return Step(action: action, args: args, state: state)
    }

    private static func parseBehavior(_ rawList: [[String: Any]]) -> [MatchedStep] {
        rawList.map { item in
            let line = item["line"] as? Int
            let action = item["action"] as? String
            let args = (item["args"] as? [Any] ?? []).compactMap { JSONValue.fromJSONObject($0) }
            let state = item["state"].flatMap { JSONValue.fromJSONObject($0) } ?? .object([:])
            return MatchedStep(line: line, action: action, args: args, state: state)
        }
    }

    private static func parseMisses(_ rawList: [[String: Any]]) -> [Miss] {
        rawList.compactMap { item in
            guard let whyObj = item["why"] as? [String: Any],
                  let kind = whyObj["kind"] as? String else {
                return nil
            }
            let from = parseStep(item["from"] as? [String: Any])
            let why: Why
            switch kind {
            case "differs":
                let step = parseStep(whyObj["step"] as? [String: Any])
                let rawDiffs = whyObj["differences"] as? [[String: Any]] ?? []
                let diffs = rawDiffs.map { d in
                    Difference(
                        path: d["path"] as? String ?? "?",
                        seen: d["seen"].flatMap { JSONValue.fromJSONObject($0) } ?? .null,
                        spec: d["spec"].flatMap { JSONValue.fromJSONObject($0) } ?? .null
                    )
                }
                why = .differs(step: step, differences: diffs)
            case "not_enabled":
                why = .notEnabled
            case "arguments":
                let rawArgs = whyObj["arguments"] as? [[Any]] ?? []
                let parsedArgs = rawArgs.map { list in
                    list.compactMap { JSONValue.fromJSONObject($0) }
                }
                why = .arguments(parsedArgs)
            default:
                why = .other(kind: kind)
            }
            return Miss(from: from, why: why)
        }
    }
}
