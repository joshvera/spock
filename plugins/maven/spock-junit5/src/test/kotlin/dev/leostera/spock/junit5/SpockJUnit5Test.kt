package dev.leostera.spock.junit5

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertThrows
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Nested
import org.junit.jupiter.api.Test
import org.junit.jupiter.api.extension.RegisterExtension
import org.slf4j.Logger
import java.nio.file.Path

class SpockJUnit5Test {
    private val specPath: Path = Path.of("../../../examples/stock_ledger.spock").toAbsolutePath().normalize()

    private class Warehouse(var free: Int, private val log: Logger? = null, private val dropCredit: Boolean = false) {
        var held: Int = 0

        init {
            log?.atInfo()?.addKeyValue("free", free)?.addKeyValue("held", held)?.log("init")
        }

        fun snapshot(): Map<String, Any> = mapOf("free" to free, "held" to held)

        fun reserve() {
            free -= 1
            held += 1
            log?.atInfo()?.addKeyValue("free", free)?.addKeyValue("held", held)?.log("reserve")
        }

        fun cancel() {
            held -= 1
            if (!dropCredit) free += 1
            log?.atInfo()?.addKeyValue("free", free)?.addKeyValue("held", held)?.log("cancel")
        }
    }

    @Test
    @SpockSpec("../../../examples/stock_ledger.spock", model = "conserved")
    fun spockSpecInjectsRecorderWithStrictDefaults(spock: SpockRecorder) {
        val w = Warehouse(2, spock.logger())
        w.reserve()
        w.cancel()
    }

    @Test
    @SpockSpec("../../../examples/stock_ledger.spock", model = "conserved")
    fun spockSpecInjectsSlf4jLoggerDirectly(log: Logger) {
        val w = Warehouse(2, log)
        w.reserve()
        w.cancel()
    }

    @Test
    @SpockSpec("../../../examples/stock_ledger.spock", model = "conserved", partial = true)
    fun spockSpecPartialOptOutAllowsSingleAction(spock: SpockRecorder) {
        val w = Warehouse(2, spock.logger())
        w.reserve()
    }

    @Test
    @SpockSpec("../../../examples/stock_ledger.spock", model = "conserved", fields = false)
    fun spockSpecActionOnlyModeWorks(spock: SpockRecorder) {
        spock.init()
        spock.step("reserve")
        spock.step("cancel")
    }

    @Nested
    inner class ProgrammaticInitExtension {
        @JvmField
        @RegisterExtension
        val spock = SpockExtension(
            spec = "../../../examples/stock_ledger.spock",
            model = "conserved",
            init = mapOf("free" to 2, "held" to 0),
        )

        @Test
        fun preSeededInitConforms(recorder: SpockRecorder) {
            recorder.step("reserve", mapOf("free" to 1, "held" to 1))
            recorder.step("cancel", mapOf("free" to 2, "held" to 0))
        }
    }

    @Nested
    inner class SuiteCoverageExtension {
        @Test
        fun suiteTrackerAggregatesAcrossPartialTraces() {
            val tracker = CoverageTracker()
            val t1 = Trace(mapOf("free" to 2, "held" to 0)).step("reserve", mapOf("free" to 1, "held" to 1))
            val t2 = Trace(mapOf("free" to 2, "held" to 0))
                .step("reserve", mapOf("free" to 1, "held" to 1))
                .step("cancel", mapOf("free" to 2, "held" to 0))
            SpockTrace.assertConforms(t1, specPath, SpockOptions(model = "conserved", partial = true, coverage = tracker))
            SpockTrace.assertConforms(t2, specPath, SpockOptions(model = "conserved", partial = true, coverage = tracker))
            tracker.assertCoverage(
                CoverageRequirement(requireAllActions = true, requireAllFields = true, maxStutters = 0),
            )
        }
    }

    @Test
    fun lowLevelCheckAndAssertConformsWork() {
        val w = Warehouse(2, dropCredit = true)
        val trace = Trace(w.snapshot())
        w.reserve()
        trace.step("reserve", w.snapshot(), emptyList())
        w.cancel()
        trace.step("cancel", w.snapshot(), emptyList())

        val divergeReport = SpockTrace.check(trace, specPath, SpockOptions(model = "conserved"))
        assertEquals(14, divergeReport.exitCode)
        assertEquals("diverges", divergeReport.outcome.kind)
        assertEquals(3, divergeReport.outcome.line)
        assertTrue(divergeReport.summary().contains("why:"))
        assertTrue(divergeReport.summary().contains("trace:"))

        val invReport = SpockTrace.check(trace, specPath, SpockOptions(model = "lost_unit"))
        assertEquals(12, invReport.exitCode)
        assertEquals("invariant", invReport.outcome.kind)
        assertEquals(3, invReport.outcome.line)
        assertTrue(invReport.summary().contains("<-- invariant violated"))

        val covErr = assertThrows(SpockConformanceException::class.java) {
            val partial = Trace(mapOf("free" to 2, "held" to 0))
            partial.step("reserve", mapOf("free" to 1, "held" to 1))
            SpockTrace.assertConforms(partial, specPath, SpockOptions(model = "conserved"))
        }
        assertEquals(16, covErr.report?.exitCode)
        assertTrue(covErr.message!!.contains("hint: pass partial = true or fields = false"))
    }
}
