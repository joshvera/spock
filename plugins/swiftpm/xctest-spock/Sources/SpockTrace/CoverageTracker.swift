import Foundation

public struct CoverageRequirement: Sendable {
    public var requireAllActions: Bool
    public var requireActions: [String]
    public var requireAllFields: Bool
    public var requireFields: [String]
    public var maxStutters: Int?

    public init(
        requireAllActions: Bool = false,
        requireActions: [String] = [],
        requireAllFields: Bool = false,
        requireFields: [String] = [],
        maxStutters: Int? = nil
    ) {
        self.requireAllActions = requireAllActions
        self.requireActions = requireActions
        self.requireAllFields = requireAllFields
        self.requireFields = requireFields
        self.maxStutters = maxStutters
    }
}

public struct CoverageResult: Sendable, Equatable {
    public let ok: Bool
    public let missingActions: [String]
    public let missingFields: [String]
    public let stutters: Int
    public let message: String
}

/// Thread-safe suite-level coverage tracker across tests.
public final class CoverageTracker: @unchecked Sendable {
    private let lock = NSLock()
    private var traces = 0
    private var lines = 0
    private var stutters = 0
    private var actions = Set<String>()
    private var leafActions = Set<String>()
    private var fields = Set<String>()
    private var specFields = Set<String>()

    public init() {}

    public func record(_ report: Report) {
        lock.lock()
        defer { lock.unlock() }
        traces += 1
        lines += report.states
        guard let cov = report.coverage else { return }
        stutters += cov.stutters
        actions.formUnion(cov.actions)
        leafActions.formUnion(cov.leafActions)
        fields.formUnion(cov.observedFields)
        specFields.formUnion(cov.specFields)
    }

    public func check(_ req: CoverageRequirement) -> CoverageResult {
        lock.lock()
        let curTraces = traces
        let curActions = actions
        let curLeafActions = leafActions
        let curFields = fields
        let curSpecFields = specFields
        let curStutters = stutters
        lock.unlock()

        let hasPositiveRequirement =
            req.requireAllActions
            || !req.requireActions.isEmpty
            || req.requireAllFields
            || !req.requireFields.isEmpty
        if curTraces == 0 && hasPositiveRequirement {
            return CoverageResult(
                ok: false,
                missingActions: req.requireActions.sorted(),
                missingFields: req.requireFields.sorted(),
                stutters: 0,
                message: "spock coverage failed: no matching traces were recorded"
            )
        }

        var missingActions = Set<String>()
        if req.requireAllActions {
            missingActions.formUnion(curLeafActions.subtracting(curActions))
        }
        for wanted in req.requireActions {
            let suffix = "::\(wanted)"
            if !curActions.contains(wanted) && !curActions.contains(where: { $0.hasSuffix(suffix) }) {
                missingActions.insert(wanted)
            }
        }

        var missingFields = Set<String>()
        if req.requireAllFields {
            missingFields.formUnion(curSpecFields.subtracting(curFields))
        }
        for wanted in req.requireFields {
            if curFields.contains(wanted) { continue }
            let prefix = "\(wanted)."
            let leaves = curSpecFields.filter { $0.hasPrefix(prefix) }
            if leaves.isEmpty || !leaves.allSatisfy({ curFields.contains($0) }) {
                missingFields.insert(wanted)
            }
        }

        let sortedActions = missingActions.sorted()
        let sortedFields = missingFields.sorted()
        var problems: [String] = []
        if !sortedActions.isEmpty {
            problems.append("missing actions: \(sortedActions.joined(separator: ", "))")
        }
        if !sortedFields.isEmpty {
            problems.append("missing fields: \(sortedFields.joined(separator: ", "))")
        }
        if let max = req.maxStutters, curStutters > max {
            problems.append("stutters \(curStutters) exceeded maxStutters \(max)")
        }

        if problems.isEmpty {
            return CoverageResult(
                ok: true,
                missingActions: [],
                missingFields: [],
                stutters: curStutters,
                message: "spock coverage ok (\(curActions.count)/\(curLeafActions.count) actions, \(curFields.count)/\(curSpecFields.count) fields, \(curStutters) stutters)"
            )
        }
        return CoverageResult(
            ok: false,
            missingActions: sortedActions,
            missingFields: sortedFields,
            stutters: curStutters,
            message: "spock coverage failed: \(problems.joined(separator: "; "))"
        )
    }

    public func assertCoverage(_ req: CoverageRequirement) throws {
        let res = check(req)
        if !res.ok {
            throw SpockConformanceError(message: res.message, report: nil)
        }
    }

    public func reset() {
        lock.lock()
        defer { lock.unlock() }
        traces = 0
        lines = 0
        stutters = 0
        actions.removeAll()
        leafActions.removeAll()
        fields.removeAll()
        specFields.removeAll()
    }
}
