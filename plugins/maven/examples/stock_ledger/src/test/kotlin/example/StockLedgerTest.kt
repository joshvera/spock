package example

import dev.leostera.spock.junit5.SpockRecorder
import dev.leostera.spock.junit5.SpockSpec
import dev.leostera.spock.trace.spockTrace
import org.junit.jupiter.api.Test
import org.slf4j.Logger

class StockLedgerTest {
    private data class Snapshot(val free: Int, val held: Int)

    @Test
    @SpockSpec("spec/stock_ledger.spock", model = "conserved")
    fun reserveAndCancelConformViaSlf4j(spock: SpockRecorder) {
        val ledger = StockLedger(2, spock.logger())
        ledger.reserve()
        ledger.cancel()
    }

    @Test
    @SpockSpec("spec/stock_ledger.spock", model = "conserved")
    fun reserveAndCancelConformWithInjectedLogger(log: Logger) {
        val ledger = StockLedger(2, log)
        ledger.reserve()
        ledger.cancel()
    }

    @Test
    @SpockSpec("spec/stock_ledger.spock", model = "conserved", partial = true)
    fun partialScenarioOptOut(spock: SpockRecorder) {
        val ledger = StockLedger(2, spock.logger())
        ledger.reserve()
    }

    @Test
    @SpockSpec("spec/stock_ledger.spock", model = "conserved", fields = false)
    fun actionOnlyModeOptOut(spock: SpockRecorder) {
        val ledger = StockLedger(2, spock.logger())
        ledger.reserve()
        ledger.cancel()
    }

    @Test
    fun explicitDataClassTraceConforms() {
        spockTrace("spec/stock_ledger.spock", model = "conserved") { rec ->
            rec.init(Snapshot(free = 2, held = 0))
            rec.step("reserve", Snapshot(free = 1, held = 1))
            rec.step("cancel", Snapshot(free = 2, held = 0))
        }
    }
}
