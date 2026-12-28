import Foundation
import SpockLogging
import StockLedger
import XCTest
import XCTestSpock

final class FailingExamplesTests: XCTestCase {
    private func requireFailingExamples() throws {
        try XCTSkipIf(
            ProcessInfo.processInfo.environment["SPOCK_FAILING_EXAMPLES"] == nil,
            "set SPOCK_FAILING_EXAMPLES=1 to run intentionally failing Spock examples"
        )
    }

    func testFailingDivergence() throws {
        try requireFailingExamples()
        let rec = spockExpect(SpecHelper.stockLedgerPath, model: "conserved")

        var ledger = StockLedger(initialFree: 2, logger: rec.logger(label: "ledger"))
        ledger.reserve()
        ledger.cancelBuggy()
    }

    func testFailingInvariantViolation() throws {
        try requireFailingExamples()
        let rec = spockExpect(SpecHelper.stockLedgerPath, model: "lost_unit")

        var ledger = StockLedger(initialFree: 2, logger: rec.logger(label: "ledger"))
        ledger.reserve()
        ledger.cancelBuggy()
    }

    func testFailingCoverageGate() throws {
        try requireFailingExamples()
        let rec = spockExpect(SpecHelper.stockLedgerPath, model: "conserved")

        var ledger = StockLedger(initialFree: 2, logger: rec.logger(label: "ledger"))
        ledger.reserve()
    }
}
