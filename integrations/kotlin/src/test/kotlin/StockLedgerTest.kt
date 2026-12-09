package example

import java.nio.file.Path
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith
import kotlin.test.assertNotSame
import kotlin.test.assertTrue

class StockLedgerTest {
    private fun checker(spec: Path = Path.of("stock_ledger.spock")) =
        SpockTrace(System.getenv("SPOCK_BIN") ?: "spock", spec)

    private fun observe(cancellation: Cancellation): StockTrace {
        val ledger = StockLedger(cancellation)
        val trace = StockTrace(ledger.snapshot())
        ledger.reserve()
        trace.step(StockAction.RESERVE, ledger.snapshot())
        ledger.cancel()
        trace.step(StockAction.CANCEL, ledger.snapshot())
        return trace
    }

    @Test
    fun healthyReserveCancelMatches() {
        // Used only for the documented red control; normal tests exercise the healthy code.
        val cancellation = if (System.getenv("INJECT_DROPPED_CREDIT") == "1")
            Cancellation.DROP_CREDIT else Cancellation.RETURN_UNIT
        val result = checker().check(observe(cancellation))
        result.assertMatches()
        assertEquals(3, result.states)
        assertEquals(3, result.matched)
    }

    @Test
    fun droppedCreditIsRejectedAtCancel() {
        val result = checker().check(observe(Cancellation.DROP_CREDIT))
        assertEquals(TraceOutcome.DIVERGES, result.outcome)
        assertEquals(3, result.states)
        assertEquals(2, result.matched)
        assertEquals(3, result.line)
        assertFailsWith<AssertionError> { result.assertMatches() }
    }

    @Test
    fun repairedAttemptMatchesWithFreshRecorder() {
        val broken = observe(Cancellation.DROP_CREDIT)
        assertFailsWith<AssertionError> { checker().check(broken).assertMatches() }
        val repaired = observe(Cancellation.RETURN_UNIT)
        assertNotSame(broken, repaired)
        val result = checker().check(repaired)
        result.assertMatches()
        assertEquals(3, result.states)
        assertEquals(3, result.matched)
    }

    @Test
    fun snapshotsComeFromImplementationAndDoNotChangeLater() {
        val ledger = StockLedger()
        val initial = ledger.snapshot()
        val trace = StockTrace(initial)
        ledger.reserve()
        val reserved = ledger.snapshot()
        trace.step(StockAction.RESERVE, reserved)
        ledger.cancel()
        assertEquals(StockSnapshot(2, 0), initial)
        assertEquals(StockSnapshot(1, 1), reserved)
        val result = checker().check(trace)
        result.assertMatches()
        assertEquals(2, result.states)
        assertEquals(2, result.matched)
    }

    @Test
    fun missingSpecIsNotEvidenceOfDivergence() {
        val result = checker(Path.of("missing-spec.spock"))
            .check(observe(Cancellation.DROP_CREDIT))
        assertEquals(TraceOutcome.ERROR, result.outcome)
        assertFailsWith<AssertionError> { result.assertMatches() }
    }

    @Test
    fun unavailableExecutableFailsInsteadOfSkipping() {
        val failure = assertFailsWith<java.io.IOException> {
            SpockTrace("/does-not-exist/spock", Path.of("stock_ledger.spock"))
                .check(observe(Cancellation.DROP_CREDIT))
        }
        assertTrue(failure.message.orEmpty().isNotEmpty())
    }
}
