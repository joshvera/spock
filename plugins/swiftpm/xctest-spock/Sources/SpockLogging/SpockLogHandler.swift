@_exported import SpockTrace
import Foundation
import Logging

/// A normalized log record delivered to an optional `SpockLogMapper`.
public struct SpockLogRecord: Sendable {
    public let label: String
    public let level: Logger.Level
    public let message: String
    public let metadata: Logger.Metadata
    public let source: String
    public let file: String
    public let function: String
    public let line: UInt

    public init(
        label: String,
        level: Logger.Level,
        message: String,
        metadata: Logger.Metadata,
        source: String,
        file: String,
        function: String,
        line: UInt
    ) {
        self.label = label
        self.level = level
        self.message = message
        self.metadata = metadata
        self.source = source
        self.file = file
        self.function = function
        self.line = line
    }

    /// Converts merged `swift-log` metadata into a JSON-safe dictionary, preserving
    /// native numeric and boolean types passed via `.stringConvertible(...)`.
    public var jsonMetadata: [String: JSONValue] {
        SpockLogHandler.convertMetadata(metadata)
    }
}

/// A Spock trace event produced by a custom `SpockLogMapper`.
public enum SpockLogEvent: Sendable, Equatable {
    case initState([String: JSONValue])
    case step(action: String, state: [String: JSONValue], args: [JSONValue]? = nil)
    case observe([String: JSONValue])
}

/// Optional mapper translating prose `swift-log` records (for example from unmodified
/// upstream libraries such as `apple/swift-cluster-membership`) into Spock trace events.
/// Return `nil` to ignore unrelated log lines.
public typealias SpockLogMapper = @Sendable (SpockLogRecord) -> SpockLogEvent?

/// `apple/swift-log` `LogHandler` backed by a `SpockRecorder`.
///
/// Respects SwiftLog's value-semantics requirements for `logLevel`, `metadata`,
/// and `metadataProvider`. Use `recorder.logger(label:)` to inject a per-test
/// `Logger` without mutating the global `LoggingSystem` (100% parallel-test safe).
public struct SpockLogHandler: LogHandler, Sendable {
    public let label: String
    public var logLevel: Logger.Level
    public var metadata: Logger.Metadata = [:]
    public var metadataProvider: Logger.MetadataProvider?

    private let recorder: SpockRecorder
    private let coerceScalarStrings: Bool
    private let mapper: SpockLogMapper?

    public init(
        label: String,
        recorder: SpockRecorder,
        level: Logger.Level = .debug,
        metadataProvider: Logger.MetadataProvider? = nil,
        coerceScalarStrings: Bool = false,
        mapper: SpockLogMapper? = nil
    ) {
        self.label = label
        self.recorder = recorder
        self.logLevel = level
        self.metadataProvider = metadataProvider
        self.coerceScalarStrings = coerceScalarStrings
        self.mapper = mapper
    }

    public subscript(metadataKey key: String) -> Logger.Metadata.Value? {
        get { metadata[key] }
        set { metadata[key] = newValue }
    }

    public func log(event: LogEvent) {
        guard !recorder.isClosed else { return }

        var merged = metadata
        if let providerMetadata = metadataProvider?.get() {
            merged.merge(providerMetadata) { _, new in new }
        }
        if let eventMetadata = event.metadata {
            merged.merge(eventMetadata) { _, new in new }
        }

        let record = SpockLogRecord(
            label: label,
            level: event.level,
            message: event.message.description,
            metadata: merged,
            source: event.source,
            file: event.file,
            function: event.function,
            line: event.line
        )

        if let mapper {
            guard let mapped = mapper(record) else { return }
            switch mapped {
            case .initState(let state):
                recorder.recordInit(state)
            case .step(let action, let state, let args):
                recorder.step(action, state: state, args: args)
            case .observe(let state):
                recorder.observe(state)
            }
            return
        }

        let state: [String: JSONValue] = recorder.actionsOnly
            ? [:]
            : Self.convertMetadata(merged, coerceScalarStrings: coerceScalarStrings)

        let msg = record.message
        if msg == "init" || (msg == "start" && recorder.trace.count == 0) {
            recorder.recordInit(state)
        } else if msg == "observe" || msg.isEmpty {
            recorder.observe(state)
        } else {
            recorder.step(msg, state: state)
        }
    }

    /// Converts `Logger.Metadata` to JSON values, preserving native `Bool`, integer,
    /// and finite floating-point types stored inside `.stringConvertible(...)` and
    /// safely sanitizing non-JSON values.
    public static func convertMetadata(
        _ metadata: Logger.Metadata,
        coerceScalarStrings: Bool = false
    ) -> [String: JSONValue] {
        var out: [String: JSONValue] = [:]
        out.reserveCapacity(metadata.count)
        for (key, value) in metadata {
            if let converted = convertValue(value, coerceScalarStrings: coerceScalarStrings) {
                out[key] = converted
            }
        }
        return out
    }

    public static func convertValue(
        _ value: Logger.MetadataValue,
        coerceScalarStrings: Bool = false
    ) -> JSONValue? {
        switch value {
        case .string(let s):
            if coerceScalarStrings {
                if s == "true" { return .bool(true) }
                if s == "false" { return .bool(false) }
                if let i = Int64(s) { return .int(i) }
            }
            return .string(s)
        case .stringConvertible(let convertible):
            if let native = JSONValue.from(any: convertible) {
                return native
            }
            // Drop non-finite floats rather than emitting invalid JSON or stringifying NaN.
            if convertible is Double || convertible is Float {
                return nil
            }
            return .string(convertible.description)
        case .dictionary(let dict):
            return .object(convertMetadata(dict, coerceScalarStrings: coerceScalarStrings))
        case .array(let arr):
            return .array(arr.compactMap { convertValue($0, coerceScalarStrings: coerceScalarStrings) })
        }
    }
}

extension SpockRecorder {
    /// Creates a `Logging.Logger` backed by this recorder without modifying
    /// global `LoggingSystem` state (safe for concurrent and parallel tests).
    ///
    /// Pass `coerceScalarStrings: true` when existing code logs integers or booleans
    /// via Swift string interpolation (e.g. `"free": "\(free)"`) rather than
    /// `.stringConvertible(free)`.
    public func logger(
        label: String = "spock",
        level: Logger.Level = .debug,
        metadataProvider: Logger.MetadataProvider? = nil,
        coerceScalarStrings: Bool = false,
        mapper: SpockLogMapper? = nil
    ) -> Logger {
        Logger(label: label) { lbl in
            SpockLogHandler(
                label: lbl,
                recorder: self,
                level: level,
                metadataProvider: metadataProvider,
                coerceScalarStrings: coerceScalarStrings,
                mapper: mapper
            )
        }
    }

    /// Creates a `SpockLogHandler` backed by this recorder.
    public func logHandler(
        label: String = "spock",
        level: Logger.Level = .debug,
        metadataProvider: Logger.MetadataProvider? = nil,
        coerceScalarStrings: Bool = false,
        mapper: SpockLogMapper? = nil
    ) -> SpockLogHandler {
        SpockLogHandler(
            label: label,
            recorder: self,
            level: level,
            metadataProvider: metadataProvider,
            coerceScalarStrings: coerceScalarStrings,
            mapper: mapper
        )
    }
}
