import Foundation

/// A JSON-compatible value that can be encoded into or decoded from a `spock trace` / `spock test` record.
public enum JSONValue: Sendable, Equatable, Codable {
    case null
    case bool(Bool)
    case int(Int64)
    case double(Double)
    case string(String)
    case array([JSONValue])
    case object([String: JSONValue])

    public init(from decoder: Decoder) throws {
        let container = try decoder.singleValueContainer()
        if container.decodeNil() {
            self = .null
        } else if let b = try? container.decode(Bool.self) {
            self = .bool(b)
        } else if let i = try? container.decode(Int64.self) {
            self = .int(i)
        } else if let d = try? container.decode(Double.self) {
            guard d.isFinite else {
                throw DecodingError.dataCorruptedError(
                    in: container,
                    debugDescription: "non-finite floating point value: \(d)"
                )
            }
            self = .double(d)
        } else if let s = try? container.decode(String.self) {
            self = .string(s)
        } else if let arr = try? container.decode([JSONValue].self) {
            self = .array(arr)
        } else if let obj = try? container.decode([String: JSONValue].self) {
            self = .object(obj)
        } else {
            throw DecodingError.dataCorruptedError(
                in: container,
                debugDescription: "unsupported JSON value"
            )
        }
    }

    public var boolValue: Bool? {
        if case .bool(let v) = self { return v }
        return nil
    }

    public var intValue: Int? {
        if case .int(let v) = self { return Int(exactly: v) }
        return nil
    }

    public var int64Value: Int64? {
        if case .int(let v) = self { return v }
        return nil
    }

    public var doubleValue: Double? {
        switch self {
        case .double(let v): return v
        case .int(let v): return Double(v)
        default: return nil
        }
    }

    public var stringValue: String? {
        if case .string(let v) = self { return v }
        return nil
    }

    public var arrayValue: [JSONValue]? {
        if case .array(let v) = self { return v }
        return nil
    }

    public var objectValue: [String: JSONValue]? {
        if case .object(let v) = self { return v }
        return nil
    }

    public func encode(to encoder: Encoder) throws {
        var container = encoder.singleValueContainer()
        switch self {
        case .null:
            try container.encodeNil()
        case .bool(let v):
            try container.encode(v)
        case .int(let v):
            try container.encode(v)
        case .double(let v):
            guard v.isFinite else {
                throw SpockProtocolError("non-finite floating point value in trace: \(v)")
            }
            try container.encode(v)
        case .string(let v):
            try container.encode(v)
        case .array(let v):
            try container.encode(v)
        case .object(let v):
            try container.encode(v)
        }
    }

    /// Encodes this value as compact canonical JSON (sorted object keys).
    public func compactJSONString() -> String {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys, .withoutEscapingSlashes]
        guard let data = try? encoder.encode(self),
              let str = String(data: data, encoding: .utf8) else {
            return "null"
        }
        return str
    }

    /// Converts an arbitrary runtime value to a `JSONValue`, returning `nil` for
    /// non-JSON-encodable values (closures, non-finite floats, opaque objects) so
    /// log/telemetry bridges never crash on unserializable attributes.
    public static func from(any value: Any?) -> JSONValue? {
        guard let value else { return .null }

        if let existing = value as? JSONValue {
            if case .double(let d) = existing, !d.isFinite {
                return nil
            }
            return existing
        }

        // Check native Swift Bool before NSNumber bridging on Darwin.
        if type(of: value) == Bool.self, let b = value as? Bool {
            return .bool(b)
        }
        if value is NSNull {
            return .null
        }
        if let n = value as? Int {
            return .int(Int64(n))
        }
        if let n = value as? Int64 {
            return .int(n)
        }
        if let n = value as? Int32 {
            return .int(Int64(n))
        }
        if let n = value as? Int16 {
            return .int(Int64(n))
        }
        if let n = value as? Int8 {
            return .int(Int64(n))
        }
        if let n = value as? UInt {
            return n <= UInt(Int64.max) ? .int(Int64(n)) : .string(String(n))
        }
        if let n = value as? UInt64 {
            return n <= UInt64(Int64.max) ? .int(Int64(n)) : .string(String(n))
        }
        if let n = value as? UInt32 {
            return .int(Int64(n))
        }
        if let n = value as? UInt16 {
            return .int(Int64(n))
        }
        if let n = value as? UInt8 {
            return .int(Int64(n))
        }
        if let d = value as? Double {
            return d.isFinite ? .double(d) : nil
        }
        if let f = value as? Float {
            let d = Double(f)
            return d.isFinite ? .double(d) : nil
        }
        if let s = value as? String {
            return .string(s)
        }
        if let s = value as? Substring {
            return .string(String(s))
        }
        if let u = value as? UUID {
            return .string(u.uuidString)
        }
        if let url = value as? URL {
            return .string(url.absoluteString)
        }
        if let date = value as? Date {
            let formatter = ISO8601DateFormatter()
            formatter.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
            return .string(formatter.string(from: date))
        }
        if let dur = value as? Duration {
            return .string("\(dur)")
        }
        if let arr = value as? [Any] {
            return .array(arr.compactMap { JSONValue.from(any: $0) })
        }
        if let dict = value as? [String: Any] {
            return .object(sanitizeDictionary(dict))
        }
        #if canImport(CoreFoundation)
        if let num = value as? NSNumber {
            if CFGetTypeID(num) == CFBooleanGetTypeID() {
                return .bool(num.boolValue)
            }
            let objCType = String(cString: num.objCType)
            if objCType == "f" || objCType == "d" {
                let d = num.doubleValue
                return d.isFinite ? .double(d) : nil
            }
            return .int(num.int64Value)
        }
        #endif
        if let encodable = value as? any Encodable {
            return try? fromEncodable(encodable)
        }
        return nil
    }

    /// Sanitizes an untyped dictionary into a JSON-compatible dictionary,
    /// silently dropping non-JSON values (such as closures or NaN/Infinity).
    public static func sanitizeDictionary(_ dict: [String: Any]) -> [String: JSONValue] {
        var result: [String: JSONValue] = [:]
        result.reserveCapacity(dict.count)
        for (key, value) in dict {
            if let sanitized = JSONValue.from(any: value) {
                result[key] = sanitized
            }
        }
        return result
    }

    /// Decodes a `JSONValue` from an arbitrary `Encodable` value.
    public static func fromEncodable(_ value: any Encodable) throws -> JSONValue {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys, .withoutEscapingSlashes]
        let data = try encoder.encode(AnyEncodable(value))
        let raw = try JSONSerialization.jsonObject(with: data, options: [.fragmentsAllowed])
        guard let converted = fromJSONObject(raw) else {
            throw SpockProtocolError("failed to convert encoded value to JSONValue")
        }
        return converted
    }

    /// Converts a Foundation `JSONSerialization` object into a `JSONValue`.
    internal static func fromJSONObject(_ raw: Any) -> JSONValue? {
        if raw is NSNull {
            return .null
        }
        #if canImport(CoreFoundation)
        if let num = raw as? NSNumber {
            if CFGetTypeID(num) == CFBooleanGetTypeID() {
                return .bool(num.boolValue)
            }
            let objCType = String(cString: num.objCType)
            if objCType == "f" || objCType == "d" {
                let d = num.doubleValue
                return d.isFinite ? .double(d) : nil
            }
            return .int(num.int64Value)
        }
        #else
        if let b = raw as? Bool {
            return .bool(b)
        }
        if let i = raw as? Int {
            return .int(Int64(i))
        }
        if let i = raw as? Int64 {
            return .int(i)
        }
        if let d = raw as? Double {
            return d.isFinite ? .double(d) : nil
        }
        #endif
        if let s = raw as? String {
            return .string(s)
        }
        if let arr = raw as? [Any] {
            return .array(arr.compactMap { fromJSONObject($0) })
        }
        if let dict = raw as? [String: Any] {
            var out: [String: JSONValue] = [:]
            out.reserveCapacity(dict.count)
            for (k, v) in dict {
                if let converted = fromJSONObject(v) {
                    out[k] = converted
                }
            }
            return .object(out)
        }
        return nil
    }
}

extension JSONValue: ExpressibleByNilLiteral {
    public init(nilLiteral: ()) { self = .null }
}

extension JSONValue: ExpressibleByBooleanLiteral {
    public init(booleanLiteral value: Bool) { self = .bool(value) }
}

extension JSONValue: ExpressibleByIntegerLiteral {
    public init(integerLiteral value: Int64) { self = .int(value) }
}

extension JSONValue: ExpressibleByFloatLiteral {
    public init(floatLiteral value: Double) { self = .double(value) }
}

extension JSONValue: ExpressibleByStringLiteral {
    public init(stringLiteral value: String) { self = .string(value) }
}

extension JSONValue: ExpressibleByArrayLiteral {
    public init(arrayLiteral elements: JSONValue...) { self = .array(elements) }
}

extension JSONValue: ExpressibleByDictionaryLiteral {
    public init(dictionaryLiteral elements: (String, JSONValue)...) {
        self = .object(Dictionary(elements, uniquingKeysWith: { _, new in new }))
    }
}

/// Type-erased wrapper so existential `any Encodable` can be passed to `JSONEncoder`.
internal struct AnyEncodable: Encodable {
    private let _encode: (Encoder) throws -> Void

    init(_ wrapped: any Encodable) {
        self._encode = { encoder in
            try wrapped.encode(to: encoder)
        }
    }

    func encode(to encoder: Encoder) throws {
        try _encode(encoder)
    }
}
