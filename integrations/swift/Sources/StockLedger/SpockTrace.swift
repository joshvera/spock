import Darwin
import Foundation

/// A small, local fixture transport, not a runner-neutral integration library.
/// The CLI alone decides conformance; an operational failure is never divergence.
struct SpockTrace {
    let executable: URL
    let spec: URL

    func check(_ recorder: TraceRecorder, model: String = "conserved") throws -> Verdict {
        let files = FileManager.default
        let directory = files.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try files.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { try? files.removeItem(at: directory) }

        let inputURL = directory.appendingPathComponent("stdin.jsonl")
        let outputURL = directory.appendingPathComponent("stdout.json")
        let errorURL = directory.appendingPathComponent("stderr.txt")
        try recorder.ndjson().write(to: inputURL)
        try Data().write(to: outputURL)
        try Data().write(to: errorURL)
        let input = try FileHandle(forReadingFrom: inputURL)
        let output = try FileHandle(forWritingTo: outputURL)
        let errors = try FileHandle(forWritingTo: errorURL)
        defer {
            try? input.close()
            try? output.close()
            try? errors.close()
        }

        let child = Process()
        child.executableURL = executable
        // Frozen 0.13.0 trace rejects --no-cache and does not use the suite cache.
        child.arguments = ["trace", spec.path, "-", "--model", model, "--json"]
        child.standardInput = input
        // Regular files avoid output-pipe deadlocks. NDJSON still arrives on stdin.
        child.standardOutput = output
        child.standardError = errors
        var environment = ProcessInfo.processInfo.environment
        environment["SPOCK_CACHE_DIR"] = directory.path
        child.environment = environment
        try child.run() // Missing/unlaunchable executable throws, never skips.

        let deadline = ProcessInfo.processInfo.systemUptime + 10
        while child.isRunning && ProcessInfo.processInfo.systemUptime < deadline {
            Thread.sleep(forTimeInterval: 0.01)
        }
        if child.isRunning {
            child.terminate()
            let grace = ProcessInfo.processInfo.systemUptime + 0.5
            while child.isRunning && ProcessInfo.processInfo.systemUptime < grace {
                Thread.sleep(forTimeInterval: 0.01)
            }
            if child.isRunning { kill(child.processIdentifier, SIGKILL) }
            child.waitUntilExit()
            throw Failure("spock trace timed out")
        }
        child.waitUntilExit()
        guard child.terminationReason == .exit else {
            throw Failure("spock trace died on signal \(child.terminationStatus)")
        }

        let report: Report
        do {
            report = try JSONDecoder().decode(Report.self, from: Data(contentsOf: outputURL))
        } catch {
            let diagnostic = String(decoding: try Data(contentsOf: errorURL), as: UTF8.self)
            throw Failure("spock status \(child.terminationStatus), invalid report: \(diagnostic.prefix(240))")
        }
        guard report.version == 1, report.model == model,
              report.states >= 0, (0...report.states).contains(report.matched),
              report.outcome.expectedStatus == child.terminationStatus else {
            throw Failure("spock report version, model, counters, or exit status disagrees")
        }
        return Verdict(status: child.terminationStatus, report: report)
    }

    struct Failure: Error, CustomStringConvertible {
        let description: String
        init(_ description: String) { self.description = description }
    }

    struct Verdict {
        let status: Int32
        let report: Report
    }

    struct Report: Decodable {
        let version: Int
        let model: String?
        let outcome: Outcome
        let states: Int
        let matched: Int
    }

    struct Outcome: Decodable {
        enum Kind: String, Decodable {
            case matches, diverges, invariant, stepProperty = "step_property", coverage, error
        }
        let kind: Kind
        let line: Int?
        let name: String?

        var expectedStatus: Int32 {
            switch kind {
            case .matches: 0
            case .invariant: 12
            case .stepProperty: 13
            case .diverges: 14
            case .coverage: 16
            case .error: 150
            }
        }
    }
}
