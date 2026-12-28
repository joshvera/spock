import Foundation

/// Missing binary, timeout, or invalid `spock trace` JSON/exit-code protocol.
/// Never represents a semantic model verdict.
public struct SpockProtocolError: Error, LocalizedError, Sendable {
    public let message: String
    public let exitCode: Int32?
    public let stderr: String

    public init(_ message: String, exitCode: Int32? = nil, stderr: String = "") {
        self.message = message
        self.exitCode = exitCode
        self.stderr = stderr
    }

    public var errorDescription: String? { message }
}

/// Semantic conformance failure (divergence, invariant, step property, coverage, or spec error).
public struct SpockConformanceError: Error, LocalizedError, Sendable {
    public let message: String
    public let report: Report?

    public init(message: String, report: Report?) {
        self.message = message
        self.report = report
    }

    public var errorDescription: String? { message }
}

/// Source location reported by `spock trace` on spec/parse errors.
public struct Location: Sendable, Equatable {
    public let file: String
    public let line: Int
    public let column: Int

    public init(file: String, line: Int, column: Int) {
        self.file = file
        self.line = line
        self.column = column
    }
}

/// A single transition step inside a miss explanation.
public struct Step: Sendable, Equatable {
    public let action: String?
    public let args: [JSONValue]
    public let state: JSONValue

    public init(action: String?, args: [JSONValue], state: JSONValue) {
        self.action = action
        self.args = args
        self.state = state
    }
}

/// One matched state in the behavior returned by `spock trace`.
public struct MatchedStep: Sendable, Equatable {
    public let line: Int?
    public let action: String?
    public let args: [JSONValue]
    public let state: JSONValue

    public init(line: Int?, action: String?, args: [JSONValue], state: JSONValue) {
        self.line = line
        self.action = action
        self.args = args
        self.state = state
    }
}

/// A single field mismatch inside a divergence explanation.
public struct Difference: Sendable, Equatable {
    public let path: String
    public let seen: JSONValue
    public let spec: JSONValue

    public init(path: String, seen: JSONValue, spec: JSONValue) {
        self.path = path
        self.seen = seen
        self.spec = spec
    }
}

/// Reason a candidate predecessor failed to match the next trace line.
public enum Why: Sendable, Equatable {
    case differs(step: Step?, differences: [Difference])
    case notEnabled
    case arguments([[JSONValue]])
    case other(kind: String)
}

/// Pairs a reachable predecessor step with why the following trace line did not match.
public struct Miss: Sendable, Equatable {
    public let from: Step?
    public let why: Why

    public init(from: Step?, why: Why) {
        self.from = from
        self.why = why
    }
}

/// Per-trace coverage metrics returned by `spock trace --json`.
public struct CoverageSummary: Sendable, Equatable {
    public let actions: [String]
    public let leafActions: [String]
    public let missingActions: [String]
    public let observedFields: [String]
    public let specFields: [String]
    public let missingFields: [String]
    public let stutters: Int

    public init(
        actions: [String],
        leafActions: [String],
        missingActions: [String],
        observedFields: [String],
        specFields: [String],
        missingFields: [String],
        stutters: Int
    ) {
        self.actions = actions
        self.leafActions = leafActions
        self.missingActions = missingActions
        self.observedFields = observedFields
        self.specFields = specFields
        self.missingFields = missingFields
        self.stutters = stutters
    }
}

/// Discriminated verdict of a `spock trace --json` report.
public enum Outcome: Sendable, Equatable {
    case matches
    case diverges(line: Int)
    case invariant(name: String, line: Int)
    case stepProperty(name: String, line: Int)
    case coverage(errors: [String])
    case checkerError(message: String)
}

/// Validated v1 JSON report returned by `spock trace --json`.
public struct Report: Sendable, Equatable {
    public let version: Int
    public let spec: String
    public let model: String?
    public let trace: String
    public let outcome: Outcome
    public let states: Int
    public let matched: Int
    public let most: Int
    public let generated: UInt64
    public let seconds: Double
    public let behavior: [MatchedStep]
    public let misses: [Miss]
    public let location: Location?
    public let coverage: CoverageSummary?
    public let exitCode: Int32

    public init(
        version: Int,
        spec: String,
        model: String?,
        trace: String,
        outcome: Outcome,
        states: Int,
        matched: Int,
        most: Int,
        generated: UInt64,
        seconds: Double,
        behavior: [MatchedStep] = [],
        misses: [Miss] = [],
        location: Location? = nil,
        coverage: CoverageSummary?,
        exitCode: Int32
    ) {
        self.version = version
        self.spec = spec
        self.model = model
        self.trace = trace
        self.outcome = outcome
        self.states = states
        self.matched = matched
        self.most = most
        self.generated = generated
        self.seconds = seconds
        self.behavior = behavior
        self.misses = misses
        self.location = location
        self.coverage = coverage
        self.exitCode = exitCode
    }

    public var matches: Bool {
        outcome == .matches && exitCode == 0
    }

    /// Formats a rich, multi-line diagnostic report including `why:`, `trace:`,
    /// and coverage `hint:` blocks.
    public var summary: String {
        let label: String
        if let model, !model.isEmpty {
            label = "\(spec) (model \(model))"
        } else {
            label = spec
        }

        switch outcome {
        case .matches:
            return "trace conforms to \(label) (\(matched)/\(states) states)"

        case .diverges(let line):
            var out = "trace diverges from \(label) at line \(line) (\(matched)/\(states) states matched)"
            out += formatMisses(misses)
            out += formatBehavior(behavior, failLine: line, tag: "diverges here")
            return out

        case .invariant(let name, let line):
            var out = "trace violates invariant \(name) in \(label) at line \(line) (\(matched)/\(states) states)"
            out += formatBehavior(behavior, failLine: line, tag: "invariant violated")
            return out

        case .stepProperty(let name, let line):
            var out = "trace violates step property \(name) in \(label) at line \(line) (\(matched)/\(states) states)"
            out += formatBehavior(behavior, failLine: line, tag: "step property violated")
            return out

        case .coverage(let errors):
            var out = "trace failed coverage gates for \(label) (\(matched)/\(states) states matched)\n\n  coverage errors:"
            for err in errors {
                out += "\n    - \(err)"
            }
            out += "\n\n  hint: pass `partial: true` or `fields: false` if a partial scenario is intentional"
            return out

        case .checkerError(let message):
            if let loc = location {
                return "spock trace error for \(label) at \(loc.file):\(loc.line):\(loc.column): \(message)"
            }
            return "spock trace error for \(label): \(message)"
        }
    }

    private func formatMisses(_ misses: [Miss]) -> String {
        guard !misses.isEmpty else { return "" }
        var out = "\n\n  why:"
        for miss in misses.prefix(5) {
            switch miss.why {
            case .differs(let step, let diffs):
                let act = step?.action ?? "init"
                let parts = diffs.map { d in
                    "\(d.path): spec expects \(d.spec.compactJSONString()), observed \(d.seen.compactJSONString())"
                }
                out += "\n    \(act) -> \(parts.joined(separator: ", "))"
            case .notEnabled:
                let from = miss.from?.action ?? "init"
                out += "\n    action is not enabled after \(from)"
            case .arguments(let argsList):
                let encoded = JSONValue.array(argsList.map { .array($0) }).compactJSONString()
                out += "\n    action enabled only with arguments: \(encoded)"
            case .other(let kind):
                out += "\n    \(kind)"
            }
        }
        return out
    }

    private func formatBehavior(_ steps: [MatchedStep], failLine: Int, tag: String) -> String {
        guard !steps.isEmpty else { return "" }
        var out = "\n\n  trace:"
        var hasFail = false
        for s in steps {
            let ln = s.line ?? 0
            let act = s.action ?? "init"
            var marker = ""
            if ln == failLine {
                hasFail = true
                marker = "  <-- \(tag)"
            }
            let lnStr = padLeft(String(ln), width: 2)
            let actStr = padRight(act, width: 18)
            out += "\n    \(lnStr)  \(actStr) \(s.state.compactJSONString())\(marker)"
        }
        if failLine > 0 && !hasFail {
            let lnStr = padLeft(String(failLine), width: 2)
            out += "\n    \(lnStr)  x \(tag)"
        }
        return out
    }

    private func padLeft(_ s: String, width: Int) -> String {
        guard s.count < width else { return s }
        return String(repeating: " ", count: width - s.count) + s
    }

    private func padRight(_ s: String, width: Int) -> String {
        guard s.count < width else { return s }
        return s + String(repeating: " ", count: width - s.count)
    }
}
