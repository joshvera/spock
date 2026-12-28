import Foundation

/// High-level options for `SpockRecorder`, `XCTestCase.spockExpect`,
/// `SpockTrace.withRecorder`, and `XCTAssertConformsToSpec`.
///
/// Strict coverage gates are enabled by default:
/// `requireAllActions = true`, `requireAllFields = true`, `maxStutters = 0`.
/// Set `partial: true` for partial scenarios, or `fields: false` for action-only mode.
public struct ExpectOptions: Sendable {
    public var model: String?
    public var root: String?
    public var spockBin: String?
    public var maxStates: Int?
    public var timeoutSeconds: TimeInterval

    /// Relaxes strict coverage defaults (`requireAllActions`, `requireAllFields`, `maxStutters = 0`).
    public var partial: Bool
    /// Controls whether state fields are captured and required.
    /// Setting `false` enables action-only mode (emits `{}` states and disables `requireAllFields`).
    public var fields: Bool
    /// Optional pre-seeded initial state for systems that do not emit an `init` event.
    public var initialState: JSONValue?

    public var requireActions: [String]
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
        partial: Bool = false,
        fields: Bool = true,
        initialState: JSONValue? = nil,
        requireActions: [String] = [],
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
        self.partial = partial
        self.fields = fields
        self.initialState = initialState
        self.requireActions = requireActions
        self.requireFields = requireFields
        self.maxStutters = maxStutters
        self.coverage = coverage
        self.daemon = daemon
        self.socket = socket
    }

    /// Resolves this high-level configuration into concrete `Options` passed to `spock trace`.
    public func resolvedOptions() -> Options {
        let requireAllActions = !partial
        let requireAllFields = !partial && fields
        let resolvedMaxStutters: Int?
        if let maxStutters {
            resolvedMaxStutters = maxStutters
        } else if !partial {
            resolvedMaxStutters = 0
        } else {
            resolvedMaxStutters = nil
        }
        return Options(
            model: model,
            root: root,
            spockBin: spockBin,
            maxStates: maxStates,
            timeoutSeconds: timeoutSeconds,
            requireAllActions: requireAllActions,
            requireActions: requireActions,
            requireAllFields: requireAllFields,
            requireFields: requireFields,
            maxStutters: resolvedMaxStutters,
            coverage: coverage,
            daemon: daemon,
            socket: socket
        )
    }
}

/// Thread-safe, async-safe trace recorder bridging production code, log/telemetry
/// handlers, and pure state-machine tests to `spock trace`.
public final class SpockRecorder: @unchecked Sendable {
    public let spec: String
    public let options: ExpectOptions
    public let trace: Trace

    private let lock = NSLock()
    private var closed = false
    private var checked = false
    private var firstError: (any Error)?

    public var actionsOnly: Bool { !options.fields }

    public init(spec: String, options: ExpectOptions = ExpectOptions()) {
        self.spec = spec
        self.options = options
        self.trace = Trace()

        if let initial = options.initialState {
            do {
                if !options.fields {
                    try self.trace.recordInit([String: JSONValue]())
                } else {
                    try self.trace.recordInit(initial)
                }
            } catch {
                self.firstError = error
            }
        }
    }

    public convenience init<S: Encodable>(
        spec: String,
        model: String? = nil,
        partial: Bool = false,
        fields: Bool = true,
        initialState: S,
        requireActions: [String] = [],
        requireFields: [String] = [],
        maxStutters: Int? = nil,
        coverage: CoverageTracker? = nil,
        root: String? = nil,
        spockBin: String? = nil,
        maxStates: Int? = nil,
        timeoutSeconds: TimeInterval = 30,
        daemon: Bool? = nil,
        socket: String? = nil
    ) {
        var opts = ExpectOptions(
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
        var encodeErr: (any Error)?
        if fields {
            do {
                opts.initialState = try JSONValue.fromEncodable(initialState)
            } catch {
                encodeErr = error
            }
        } else {
            opts.initialState = .object([:])
        }
        self.init(spec: spec, options: opts)
        if let encodeErr {
            self.recordInternalError(encodeErr)
        }
    }

    /// Returns whether this recorder has been closed for verification.
    public var isClosed: Bool {
        lock.lock()
        defer { lock.unlock() }
        return closed
    }

    /// Returns whether `check()` or `verify()` has already been invoked on this recorder.
    public var hasBeenChecked: Bool {
        lock.lock()
        defer { lock.unlock() }
        return checked
    }

    /// Marks the recorder closed so late background logs/tasks are safely ignored.
    public func close() {
        lock.lock()
        closed = true
        lock.unlock()
    }

    /// Records the initial state observation (any `Encodable` struct or dictionary).
    public func recordInit<S: Encodable>(_ state: S) {
        guard !isClosed else { return }
        do {
            if actionsOnly {
                try trace.recordInit([String: JSONValue]())
            } else {
                try trace.recordInit(state)
            }
        } catch {
            recordInternalError(error)
        }
    }

    /// Records the initial state observation from a `[String: JSONValue]` dictionary.
    public func recordInit(_ state: [String: JSONValue] = [:]) {
        guard !isClosed else { return }
        do {
            if actionsOnly {
                try trace.recordInit([String: JSONValue]())
            } else {
                try trace.recordInit(state)
            }
        } catch {
            recordInternalError(error)
        }
    }

    /// Records the initial state observation from an untyped dictionary (auto-sanitizing non-JSON values).
    public func recordInit(dictionary: [String: Any]) {
        guard !isClosed else { return }
        do {
            if actionsOnly {
                try trace.recordInit([String: JSONValue]())
            } else {
                try trace.recordInit(dictionary: dictionary)
            }
        } catch {
            recordInternalError(error)
        }
    }

    /// Records a named action and post-state observation (any `Encodable` struct or dictionary).
    public func step<S: Encodable>(
        _ action: String,
        state: S,
        args: [JSONValue]? = nil
    ) {
        guard !isClosed else { return }
        do {
            if actionsOnly {
                try trace.step(action, state: [String: JSONValue](), args: args)
            } else {
                try trace.step(action, state: state, args: args)
            }
        } catch {
            recordInternalError(error)
        }
    }

    /// Records a named action with a `[String: JSONValue]` state (defaults to `{}` for action-only mode).
    public func step(
        _ action: String,
        state: [String: JSONValue] = [:],
        args: [JSONValue]? = nil
    ) {
        guard !isClosed else { return }
        do {
            if actionsOnly {
                try trace.step(action, state: [String: JSONValue](), args: args)
            } else {
                try trace.step(action, state: state, args: args)
            }
        } catch {
            recordInternalError(error)
        }
    }

    /// Records a named action with an untyped state dictionary (auto-sanitizing non-JSON values).
    public func step(
        _ action: String,
        dictionary: [String: Any],
        args: [JSONValue]? = nil
    ) {
        guard !isClosed else { return }
        do {
            if actionsOnly {
                try trace.step(action, state: [String: JSONValue](), args: args)
            } else {
                try trace.step(action, dictionary: dictionary, args: args)
            }
        } catch {
            recordInternalError(error)
        }
    }

    /// Records an unlabeled state observation.
    public func observe<S: Encodable>(_ state: S) {
        guard !isClosed else { return }
        do {
            if actionsOnly {
                try trace.observe([String: JSONValue]())
            } else {
                try trace.observe(state)
            }
        } catch {
            recordInternalError(error)
        }
    }

    /// Records an unlabeled state observation from a `[String: JSONValue]` dictionary.
    public func observe(_ state: [String: JSONValue] = [:]) {
        guard !isClosed else { return }
        do {
            if actionsOnly {
                try trace.observe([String: JSONValue]())
            } else {
                try trace.observe(state)
            }
        } catch {
            recordInternalError(error)
        }
    }

    /// Records an unlabeled state observation from an untyped dictionary.
    public func observe(dictionary: [String: Any]) {
        guard !isClosed else { return }
        do {
            if actionsOnly {
                try trace.observe([String: JSONValue]())
            } else {
                try trace.observe(dictionary: dictionary)
            }
        } catch {
            recordInternalError(error)
        }
    }

    /// Closes this recorder and checks the collected trace against the spec,
    /// returning the validated `Report`. Throws `SpockProtocolError` on recording
    /// or subprocess/protocol failures.
    public func check() throws -> Report {
        lock.lock()
        closed = true
        checked = true
        lock.unlock()
        if let err = capturedError() {
            if let proto = err as? SpockProtocolError {
                throw proto
            }
            throw SpockProtocolError("recording error: \(err.localizedDescription)")
        }
        return try SpockTrace.check(trace, spec: spec, options: options.resolvedOptions())
    }

    /// Closes this recorder and verifies conformance, throwing `SpockConformanceError`
    /// with the full multi-line diagnostic summary if the trace does not match.
    @discardableResult
    public func verify() throws -> Report {
        let report = try check()
        guard report.matches else {
            throw SpockConformanceError(message: report.summary, report: report)
        }
        return report
    }

    private func recordInternalError(_ error: any Error) {
        lock.lock()
        if firstError == nil {
            firstError = error
        }
        lock.unlock()
    }

    private func capturedError() -> (any Error)? {
        lock.lock()
        defer { lock.unlock() }
        return firstError
    }
}
