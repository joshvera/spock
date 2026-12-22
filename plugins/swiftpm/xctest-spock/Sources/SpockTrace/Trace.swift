import Foundation

/// Records observed states and actions for a single execution attempt.
/// Every recorded state is immediately JSON-encoded so subsequent caller
/// mutations cannot corrupt recorded history.
///
/// `Trace` is safe for concurrent use across threads and Swift tasks.
public final class Trace: @unchecked Sendable {
    private let lock = NSLock()
    private var lines: [String] = []

    public init() {}

    public convenience init<S: Encodable>(initialState: S) throws {
        self.init()
        try recordInit(initialState)
    }

    public convenience init(initialState: [String: JSONValue]) throws {
        self.init()
        try recordInit(initialState)
    }

    public func recordInit<S: Encodable>(_ state: S) throws {
        let encoded = try encodeLine(action: nil, args: nil, state: state)
        try appendInitLine(encoded)
    }

    public func recordInitAny(_ state: any Encodable) throws {
        let encoded = try encodeLine(action: nil, args: nil, state: AnyEncodable(state))
        try appendInitLine(encoded)
    }

    public func recordInit(dictionary: [String: Any]) throws {
        let sanitized = JSONValue.sanitizeDictionary(dictionary)
        try recordInit(sanitized)
    }

    public func step<S: Encodable>(
        _ action: String,
        state: S,
        args: [JSONValue]? = nil
    ) throws {
        guard !action.isEmpty else {
            throw SpockProtocolError("action name must not be empty")
        }
        let encoded = try encodeLine(action: action, args: args, state: state)
        appendLine(encoded)
    }

    public func stepAny(
        _ action: String,
        state: any Encodable,
        args: [JSONValue]? = nil
    ) throws {
        guard !action.isEmpty else {
            throw SpockProtocolError("action name must not be empty")
        }
        let encoded = try encodeLine(action: action, args: args, state: AnyEncodable(state))
        appendLine(encoded)
    }

    public func step(
        _ action: String,
        dictionary: [String: Any],
        args: [JSONValue]? = nil
    ) throws {
        let sanitized = JSONValue.sanitizeDictionary(dictionary)
        try step(action, state: sanitized, args: args)
    }

    public func observe<S: Encodable>(_ state: S) throws {
        let encoded = try encodeLine(action: nil, args: nil, state: state)
        appendLine(encoded)
    }

    public func observeAny(_ state: any Encodable) throws {
        let encoded = try encodeLine(action: nil, args: nil, state: AnyEncodable(state))
        appendLine(encoded)
    }

    public func observe(dictionary: [String: Any]) throws {
        let sanitized = JSONValue.sanitizeDictionary(dictionary)
        try observe(sanitized)
    }

    public var count: Int {
        lock.lock()
        defer { lock.unlock() }
        return lines.count
    }

    public func ndjson() throws -> String {
        lock.lock()
        let copy = lines
        lock.unlock()
        guard !copy.isEmpty else {
            throw SpockProtocolError("cannot serialize an empty trace")
        }
        return copy.joined(separator: "\n") + "\n"
    }

    private func appendInitLine(_ encoded: String) throws {
        lock.lock()
        defer { lock.unlock() }
        guard lines.isEmpty else {
            throw SpockProtocolError("recordInit must be called before any step or observe")
        }
        lines.append(encoded)
    }

    private func appendLine(_ encoded: String) {
        lock.lock()
        lines.append(encoded)
        lock.unlock()
    }

    private func encodeLine<S: Encodable>(
        action: String?,
        args: [JSONValue]?,
        state: S
    ) throws -> String {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys, .withoutEscapingSlashes]
        let stateData = try encoder.encode(state)
        let stateObj = try JSONSerialization.jsonObject(with: stateData, options: [])
        guard stateObj is [String: Any] else {
            throw SpockProtocolError("state must encode to a JSON object")
        }

        var record: [String: Any] = ["state": stateObj]
        if let action {
            record["action"] = action
            if let args {
                let argsData = try encoder.encode(args)
                record["args"] = try JSONSerialization.jsonObject(with: argsData, options: [])
            }
        }
        let data = try JSONSerialization.data(
            withJSONObject: record,
            options: [.sortedKeys, .withoutEscapingSlashes]
        )
        guard let str = String(data: data, encoding: .utf8) else {
            throw SpockProtocolError("failed to UTF-8 encode trace line")
        }
        return str
    }
}
