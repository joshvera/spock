import Foundation
import SpockLogging
import StockLedger
import XCTest
import XCTestSpock

enum SpecHelper {
    static let stockLedgerPath: String = URL(fileURLWithPath: #filePath)
        .deletingLastPathComponent()
        .deletingLastPathComponent()
        .deletingLastPathComponent()
        .appendingPathComponent("spec/stock_ledger.spock")
        .path
}

final class StockLedgerTests: XCTestCase {
    func testLedgerConformsViaSwiftLog() {
        let rec = spockExpect(SpecHelper.stockLedgerPath, model: "conserved")

        var ledger = StockLedger(initialFree: 2, logger: rec.logger(label: "ledger"))
        ledger.reserve()
        ledger.cancel()
    }

    func testLedgerPartialOptOut() {
        let rec = spockExpect(SpecHelper.stockLedgerPath, model: "conserved", partial: true)

        var ledger = StockLedger(initialFree: 2, logger: rec.logger(label: "ledger"))
        ledger.reserve()
    }

    func testLedgerConformsViaExplicitStructs() {
        struct Snapshot: Encodable, Sendable {
            let free: Int
            let held: Int
        }

        let rec = spockExpect(SpecHelper.stockLedgerPath, model: "conserved")
        rec.recordInit(Snapshot(free: 2, held: 0))
        rec.step("reserve", state: Snapshot(free: 1, held: 1))
        rec.step("cancel", state: Snapshot(free: 2, held: 0))
    }
}
