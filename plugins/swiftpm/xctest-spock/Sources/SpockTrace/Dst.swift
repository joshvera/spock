import Foundation

/// Default control-plane character device exposed by `spock-dst-wasm`.
public let dstCtlPath = "/dev/spock_ctl"

/// Chaos intensity presets understood by the Spock DST host control plane.
public enum DstIntensity: String, Sendable, Equatable {
    case low
    case medium
    case high
}

/// Environment helpers reading `SPOCK_SEED`, `SPOCK_STEPS`, and `SPOCK_FAULTS`
/// injected by `spock test` (`mode = dst`).
public enum DstEnv {
    public static func seed(
        default defaultSeed: UInt64 = 0,
        environment: [String: String] = ProcessInfo.processInfo.environment
    ) -> UInt64 {
        guard let raw = environment["SPOCK_SEED"]?.trimmingCharacters(in: .whitespacesAndNewlines),
              let parsed = UInt64(raw)
        else {
            return defaultSeed
        }
        return parsed
    }

    public static func steps(
        default defaultSteps: Int = 50,
        environment: [String: String] = ProcessInfo.processInfo.environment
    ) -> Int {
        guard let raw = environment["SPOCK_STEPS"]?.trimmingCharacters(in: .whitespacesAndNewlines),
              let parsed = Int(raw), parsed > 0
        else {
            return defaultSteps
        }
        return parsed
    }

    public static func faults(
        environment: [String: String] = ProcessInfo.processInfo.environment
    ) -> [String: Int] {
        guard let raw = environment["SPOCK_FAULTS"],
              let data = raw.data(using: .utf8),
              let decoded = try? JSONDecoder().decode([String: Int].self, from: data)
        else {
            return [:]
        }
        return decoded
    }

    public static func faultPct(
        _ key: String,
        environment: [String: String] = ProcessInfo.processInfo.environment
    ) -> Int {
        let v = faults(environment: environment)[key] ?? 0
        return max(0, min(100, v))
    }

    public static func isDst(
        environment: [String: String] = ProcessInfo.processInfo.environment
    ) -> Bool {
        environment["SPOCK_SEED"] != nil || FileManager.default.fileExists(atPath: dstCtlPath)
    }
}

/// Deterministic SplitMix64 PRNG seeded from `SPOCK_SEED` with zero OS entropy.
///
/// Output sequence is bit-identical to `spock_trace::dst::Rng` and `spock-dst-wasm`.
public struct DstRng: Sendable, Equatable {
    private static let gamma: UInt64 = 0x9e37_79b9_7f4a_7c15
    private static let mul1: UInt64 = 0xbf58_476d_1ce4_e5b9
    private static let mul2: UInt64 = 0x94d0_49bb_1331_11eb

    private var state: UInt64

    public init(seed: UInt64) {
        self.state = seed ^ Self.gamma
    }

    public static func fromEnv(
        environment: [String: String] = ProcessInfo.processInfo.environment
    ) -> DstRng {
        DstRng(seed: DstEnv.seed(environment: environment))
    }

    public mutating func nextUInt64() -> UInt64 {
        state = state &+ Self.gamma
        var z = state
        z = (z ^ (z >> 30)) &* Self.mul1
        z = (z ^ (z >> 27)) &* Self.mul2
        return z ^ (z >> 31)
    }

    public mutating func nextUInt32() -> UInt32 {
        UInt32(truncatingIfNeeded: nextUInt64() >> 32)
    }

    public mutating func nextInt(upperBound: Int) -> Int {
        guard upperBound > 0 else { return 0 }
        return Int(nextUInt64() % UInt64(upperBound))
    }

    public mutating func chancePct(_ pct: Int) -> Bool {
        if pct <= 0 { return false }
        if pct >= 100 {
            _ = nextUInt64()
            return true
        }
        return Int(nextUInt64() % 100) < pct
    }

    public mutating func shuffle<T>(_ items: inout [T]) {
        guard items.count > 1 else { return }
        for i in stride(from: items.count - 1, through: 1, by: -1) {
            let j = nextInt(upperBound: i + 1)
            if i != j {
                items.swapAt(i, j)
            }
        }
    }
}

/// NDJSON trace emitter for `spock test` (`mode = dst`) simulations.
public final class DstEmitter: @unchecked Sendable {
    private struct InitEnvelope<S: Encodable>: Encodable {
        let state: S
    }

    private struct StepEnvelope<S: Encodable>: Encodable {
        let action: String
        let args: [JSONValue]?
        let state: S
    }

    private let lock = NSLock()
    private let writeLine: (String) -> Void
    private let encoder: JSONEncoder

    public init(writeLine: ((String) -> Void)? = nil) {
        let enc = JSONEncoder()
        enc.outputFormatting = [.sortedKeys, .withoutEscapingSlashes]
        self.encoder = enc
        self.writeLine = writeLine ?? { line in
            var data = Data(line.utf8)
            data.append(0x0A)
            FileHandle.standardOutput.write(data)
        }
    }

    public func emitInit<S: Encodable>(_ state: S) throws {
        let data = try encoder.encode(InitEnvelope(state: state))
        guard let line = String(data: data, encoding: .utf8) else { return }
        lock.lock()
        defer { lock.unlock() }
        writeLine(line)
    }

    public func emitStep<S: Encodable>(
        _ action: String,
        args: [JSONValue]? = nil,
        state: S
    ) throws {
        let data = try encoder.encode(StepEnvelope(action: action, args: args, state: state))
        guard let line = String(data: data, encoding: .utf8) else { return }
        lock.lock()
        defer { lock.unlock() }
        writeLine(line)
    }
}

/// Error returned when a `/dev/spock_ctl` control-plane RPC fails.
public struct DstCtlError: Error, LocalizedError, Sendable, Equatable {
    public let op: String
    public let message: String

    public init(op: String, message: String) {
        self.op = op
        self.message = message
    }

    public var errorDescription: String? { "DstCtl(\(op)): \(message)" }
}

/// Client for the Spock DST host control plane (`/dev/spock_ctl` JSON-lines protocol).
public final class DstCtl: @unchecked Sendable {
    private let lock = NSLock()
    private let exchange: (String) throws -> String

    /// Connects to `/dev/spock_ctl` inside `spock-dst-wasm`.
    public static func connect(path: String = dstCtlPath) throws -> DstCtl {
        guard let handle = FileHandle(forUpdatingAtPath: path) else {
            throw DstCtlError(op: "connect", message: "cannot open \(path)")
        }
        return DstCtl { reqLine in
            var payload = Data(reqLine.utf8)
            payload.append(0x0A)
            try handle.write(contentsOf: payload)
            var buf = Data()
            while true {
                guard let chunk = try handle.read(upToCount: 1), !chunk.isEmpty else {
                    break
                }
                if chunk[0] == 0x0A { break }
                buf.append(chunk)
            }
            guard let reply = String(data: buf, encoding: .utf8), !reply.isEmpty else {
                throw DstCtlError(op: "read", message: "empty response from \(path)")
            }
            return reply
        }
    }

    /// Creates a `DstCtl` backed by a custom request-line -> response-line transport (for tests).
    public init(exchange: @escaping (String) throws -> String) {
        self.exchange = exchange
    }

    /// Sends an arbitrary `{ "op": ..., ... }` JSON-line RPC and validates `{ "ok": true }`.
    @discardableResult
    public func call(op: String, params: [String: JSONValue] = [:]) throws -> [String: JSONValue] {
        var req = params
        req["op"] = .string(op)
        let enc = JSONEncoder()
        enc.outputFormatting = [.sortedKeys, .withoutEscapingSlashes]
        let reqData = try enc.encode(JSONValue.object(req))
        guard let reqLine = String(data: reqData, encoding: .utf8) else {
            throw DstCtlError(op: op, message: "failed to encode request")
        }

        let replyLine: String = try {
            lock.lock()
            defer { lock.unlock() }
            return try exchange(reqLine)
        }()

        guard let replyData = replyLine.data(using: .utf8),
              let parsed = try? JSONDecoder().decode(JSONValue.self, from: replyData),
              let obj = parsed.objectValue
        else {
            throw DstCtlError(op: op, message: "invalid JSON response: \(replyLine)")
        }

        if obj["ok"]?.boolValue != true {
            let msg = obj["error"]?.stringValue ?? "control-plane returned ok=false"
            throw DstCtlError(op: op, message: msg)
        }
        return obj
    }

    public func ping() throws -> [String: JSONValue] { try call(op: "ping") }
    public func timeNow() throws -> [String: JSONValue] { try call(op: "time.now") }
    public func timeAdvance(ms: Int) throws -> [String: JSONValue] {
        try call(op: "time.advance", params: ["ms": .int(Int64(ms))])
    }
    public func vfsStats() throws -> [String: JSONValue] { try call(op: "vfs.stats") }
    public func vfsPowerLoss() throws -> [String: JSONValue] { try call(op: "vfs.power_loss") }
    public func netStats() throws -> [String: JSONValue] { try call(op: "net.stats") }
    public func netPartition(_ groupA: [String], _ groupB: [String]) throws -> [String: JSONValue] {
        try call(
            op: "net.partition",
            params: [
                "a": .array(groupA.map(JSONValue.string)),
                "b": .array(groupB.map(JSONValue.string)),
            ]
        )
    }
    public func netHeal() throws -> [String: JSONValue] { try call(op: "net.heal") }
    public func faultsChaos(_ intensity: DstIntensity) throws -> [String: JSONValue] {
        try call(op: "faults.chaos", params: ["intensity": .string(intensity.rawValue)])
    }
    public func faultsClear() throws -> [String: JSONValue] { try call(op: "faults.clear") }
    public func traceEmit(channel: String, event: [String: JSONValue]) throws -> [String: JSONValue] {
        try call(op: "trace.emit", params: ["channel": .string(channel), "event": .object(event)])
    }
    public func traceRead() throws -> [String: JSONValue] { try call(op: "trace.read") }
    public func traceClear() throws -> [String: JSONValue] { try call(op: "trace.clear") }
}
