package example

import dev.leostera.spock.junit5.SpockRecorder
import dev.leostera.spock.junit5.SpockSpec
import org.junit.jupiter.api.Tag
import org.junit.jupiter.api.Test

/**
 * Intentionally failing Spock conformance examples demonstrating rich diagnostics:
 * 1. Divergence (`why:` field diff + `trace:`)
 * 2. Invariant violation on `lost_unit` (`<-- invariant violated`)
 * 3. Strict coverage gate failure (`coverage errors:` + `hint:`)
 *
 * Run with: SPOCK_FAILING_EXAMPLES=1 gradle test
 */
@Tag("failing_example")
class FailingExamplesTest {
    @Test
    @SpockSpec("spec/stock_ledger.spock", model = "conserved")
    fun failingDivergence(spock: SpockRecorder) {
        val ledger = StockLedger(2, spock.logger())
        ledger.reserve()
        ledger.cancelBuggy()
    }

    @Test
    @SpockSpec("spec/stock_ledger.spock", model = "lost_unit")
    fun failingInvariantViolationOnLostUnit(spock: SpockRecorder) {
        val ledger = StockLedger(2, spock.logger())
        ledger.reserve()
        ledger.cancelBuggy()
    }

    @Test
    @SpockSpec("spec/stock_ledger.spock", model = "conserved")
    fun failingStrictCoverageGate(spock: SpockRecorder) {
        val ledger = StockLedger(2, spock.logger())
        ledger.reserve()
    }
}
