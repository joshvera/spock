import Foundation

/// Error thrown by a `SpockDriver` implementation and forwarded to `spock` as `{"error":"..."}`.
public struct SpockDriveError: Error, LocalizedError, Sendable, Equatable {
    public let message: String

    public init(_ message: String) {
        self.message = message
    }

    public var errorDescription: String? { message }
}

/// Context delivered to `SpockDriver.reset(_:)` at the start of each `mode = drive` run.
public struct DriveResetContext: Sendable, Equatable {
    public let run: Int
    public let seed: UInt64
    public let faults: JSONValue?

    public init(run: Int, seed: UInt64, faults: JSONValue? = nil) {
        self.run = run
        self.seed = seed
        self.faults = faults
    }
}

/// Implementation target driven by `spock test` (`mode = drive`) or `spock trace drive`.
///
/// Implement `reset(_:)` to reinitialize the system under test and return its initial state,
/// and `step(_:args:)` to execute an action and return the independently observed post-state.
public protocol SpockDriver {
    associatedtype State: Encodable

    mutating func reset(_ context: DriveResetContext) throws -> State
    mutating func step(_ action: String, args: [JSONValue]) throws -> State
}

/// Runs a line-delimited JSON stdio loop compatible with `spock test` (`mode = drive`)
/// and `spock trace drive`.
///
/// Wire protocol:
/// - `<- {"op":"reset","run":0,"seed":1,"faults":...}` -> `{"state":{...}}`
/// - `<- {"op":"step","action":"State::reserve","args":[...]}` -> `{"state":{...}}`
/// - `<- {"op":"quit"}` -> exits cleanly
///
/// By default, `stripActionPrefix` is `true`, stripping leading type/module qualifiers
/// (e.g. `"State::reserve"` -> `"reserve"`) before invoking `step(_:args:)`.
public enum SpockDrive {
    private struct IncomingCommand: Decodable {
        let op: String
        let run: Int?
        let seed: UInt64?
        let faults: JSONValue?
        let action: String?
        let args: [JSONValue]?
    }

    private struct StateEnvelope<S: Encodable>: Encodable {
        let state: S
    }

    private struct ErrorEnvelope: Encodable {
        let error: String
    }

    /// Runs `driver` over stdin/stdout until `{"op":"quit"}` or EOF.
    /// Writes unbuffered UTF-8 JSON lines directly to `FileHandle.standardOutput`.
    public static func run<D: SpockDriver>(
        _ driver: inout D,
        stripActionPrefix: Bool = true
    ) {
        serve(
            driver: &driver,
            stripActionPrefix: stripActionPrefix,
            readLine: { Swift.readLine(strippingNewline: true) },
            writeLine: { line in
                var data = Data(line.utf8)
                data.append(0x0A)
                FileHandle.standardOutput.write(data)
            }
        )
    }

    /// Convenience closure-based entrypoint for short `mode = drive` drivers.
    public static func run<S: Encodable>(
        stripActionPrefix: Bool = true,
        reset: @escaping (DriveResetContext) throws -> S,
        step: @escaping (String, [JSONValue]) throws -> S
    ) {
        var driver = ClosureDriver(resetFn: reset, stepFn: step)
        run(&driver, stripActionPrefix: stripActionPrefix)
    }

    /// Testable in-process runner accepting custom line reader and writer closures.
    public static func serve<D: SpockDriver>(
        driver: inout D,
        stripActionPrefix: Bool = true,
        readLine: () -> String?,
        writeLine: (String) -> Void
    ) {
        let decoder = JSONDecoder()
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys, .withoutEscapingSlashes]

        func emitError(_ message: String) {
            if let data = try? encoder.encode(ErrorEnvelope(error: message)),
               let text = String(data: data, encoding: .utf8) {
                writeLine(text)
            } else {
                writeLine("{\"error\":\"encoding failure\"}")
            }
        }

        func emitState(_ state: D.State) {
            do {
                let data = try encoder.encode(StateEnvelope(state: state))
                guard let text = String(data: data, encoding: .utf8) else {
                    emitError("failed to UTF-8 encode state response")
                    return
                }
                writeLine(text)
            } catch {
                emitError("failed to encode state: \(error.localizedDescription)")
            }
        }

        while let rawLine = readLine() {
            let trimmed = rawLine.trimmingCharacters(in: .whitespacesAndNewlines)
            if trimmed.isEmpty { continue }

            let cmd: IncomingCommand
            do {
                cmd = try decoder.decode(IncomingCommand.self, from: Data(trimmed.utf8))
            } catch {
                emitError("invalid JSON command: \(error.localizedDescription)")
                continue
            }

            switch cmd.op {
            case "reset":
                let ctx = DriveResetContext(
                    run: cmd.run ?? 0,
                    seed: cmd.seed ?? 0,
                    faults: cmd.faults
                )
                do {
                    let state = try driver.reset(ctx)
                    emitState(state)
                } catch {
                    emitError(error.localizedDescription)
                }

            case "step":
                guard let rawAction = cmd.action, !rawAction.isEmpty else {
                    emitError("missing action field")
                    continue
                }
                let action = stripActionPrefix ? normalizeAction(rawAction) : rawAction
                do {
                    let state = try driver.step(action, args: cmd.args ?? [])
                    emitState(state)
                } catch {
                    emitError(error.localizedDescription)
                }

            case "quit":
                return

            default:
                emitError("unknown op: \(cmd.op)")
            }
        }
    }

    /// Strips any leading `Type::` or `module::Type::` qualifier from an action name.
    public static func normalizeAction(_ raw: String) -> String {
        if let range = raw.range(of: "::", options: .backwards) {
            return String(raw[range.upperBound...])
        }
        return raw
    }
}

private struct ClosureDriver<S: Encodable>: SpockDriver {
    let resetFn: (DriveResetContext) throws -> S
    let stepFn: (String, [JSONValue]) throws -> S

    mutating func reset(_ context: DriveResetContext) throws -> S {
        try resetFn(context)
    }

    mutating func step(_ action: String, args: [JSONValue]) throws -> S {
        try stepFn(action, args)
    }
}
