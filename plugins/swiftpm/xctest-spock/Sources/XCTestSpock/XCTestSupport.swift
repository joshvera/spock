@_exported import SpockTrace
import Foundation
import XCTest

extension XCTestCase {
    /// Creates a `SpockRecorder` for `spec` and registers an `addTeardownBlock` hook
    /// that automatically verifies the trace when the test ends.
    ///
    /// Strict coverage defaults are enabled automatically (`requireAllActions = true`,
    /// `requireAllFields = true`, `maxStutters = 0`). Pass `partial: true` or
    /// `fields: false` to relax them.
    ///
    /// If the test has already failed before teardown, the Spock check is skipped
    /// so normal XCTest assertion failures are not obscured.
    @discardableResult
    public func spockExpect(
        _ spec: String,
        model: String? = nil,
        options: ExpectOptions = ExpectOptions(),
        file: StaticString = #filePath,
        line: UInt = #line
    ) -> SpockRecorder {
        var opts = options
        if let model { opts.model = model }
        let recorder = SpockRecorder(spec: spec, options: opts)
        registerSpockTeardown(recorder: recorder, file: file, line: line)
        return recorder
    }

    /// Convenience overload of `spockExpect` with inline keyword parameters.
    @discardableResult
    public func spockExpect(
        _ spec: String,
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
        file: StaticString = #filePath,
        line: UInt = #line
    ) -> SpockRecorder {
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
        return spockExpect(spec, options: opts, file: file, line: line)
    }

    /// Convenience overload of `spockExpect` with a pre-seeded `Encodable` initial state.
    @discardableResult
    public func spockExpect<S: Encodable>(
        _ spec: String,
        model: String? = nil,
        initialState: S,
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
        file: StaticString = #filePath,
        line: UInt = #line
    ) -> SpockRecorder {
        let recorder = SpockRecorder(
            spec: spec,
            model: model,
            partial: partial,
            fields: fields,
            initialState: initialState,
            requireActions: requireActions,
            requireFields: requireFields,
            maxStutters: maxStutters,
            coverage: coverage,
            root: root,
            spockBin: spockBin,
            maxStates: maxStates,
            timeoutSeconds: timeoutSeconds,
            daemon: daemon,
            socket: socket
        )
        registerSpockTeardown(recorder: recorder, file: file, line: line)
        return recorder
    }

    private func registerSpockTeardown(
        recorder: SpockRecorder,
        file: StaticString,
        line: UInt
    ) {
        let runBox = TestRunBox(self.testRun)
        addTeardownBlock {
            if recorder.hasBeenChecked {
                return
            }
            recorder.close()
            if let run = runBox.testRun, run.failureCount > 0 {
                return
            }
            do {
                let report = try recorder.check()
                if !report.matches {
                    XCTFail(report.summary, file: file, line: line)
                }
            } catch {
                XCTFail("spock trace failed: \(error.localizedDescription)", file: file, line: line)
            }
        }
    }
}

private final class TestRunBox: @unchecked Sendable {
    let testRun: XCTestRun?
    init(_ testRun: XCTestRun?) {
        self.testRun = testRun
    }
}

/// XCTest assertion helper for Spock trace conformance with strict coverage defaults.
@discardableResult
public func XCTAssertConformsToSpec(
    _ trace: Trace,
    spec: String,
    model: String? = nil,
    options: ExpectOptions = ExpectOptions(),
    file: StaticString = #filePath,
    line: UInt = #line
) -> Report? {
    var opts = options
    if let model { opts.model = model }
    return XCTAssertConformsToSpec(
        trace,
        spec: spec,
        options: opts.resolvedOptions(),
        file: file,
        line: line
    )
}

/// Low-level XCTest assertion helper accepting explicit `Options`.
@discardableResult
public func XCTAssertConformsToSpec(
    _ trace: Trace,
    spec: String,
    options: Options,
    file: StaticString = #filePath,
    line: UInt = #line
) -> Report? {
    do {
        let report = try SpockTrace.check(trace, spec: spec, options: options)
        if !report.matches {
            XCTFail(report.summary, file: file, line: line)
        }
        return report
    } catch {
        XCTFail("spock trace failed: \(error.localizedDescription)", file: file, line: line)
        return nil
    }
}

/// XCTest assertion helper for suite-level `CoverageTracker` checks.
public func XCTAssertSpockCoverage(
    _ tracker: CoverageTracker,
    _ requirement: CoverageRequirement = CoverageRequirement(
        requireAllActions: true,
        requireAllFields: true,
        maxStutters: 0
    ),
    file: StaticString = #filePath,
    line: UInt = #line
) {
    let result = tracker.check(requirement)
    if !result.ok {
        XCTFail(result.message, file: file, line: line)
    }
}
