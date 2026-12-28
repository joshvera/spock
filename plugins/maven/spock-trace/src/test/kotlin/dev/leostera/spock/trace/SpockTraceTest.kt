package dev.leostera.spock.trace

import dev.leostera.spock.trace.coroutines.SpockRecorderContext
import dev.leostera.spock.trace.coroutines.currentSpockRecorder
import dev.leostera.spock.trace.coroutines.withSpockRecorder
import dev.leostera.spock.trace.otel.spanProcessor
import dev.leostera.spock.trace.slf4j.Slf4jLogMapper
import io.opentelemetry.api.common.AttributeKey
import io.opentelemetry.api.common.Attributes
import io.opentelemetry.sdk.trace.SdkTracerProvider
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withContext
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertThrows
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test
import org.slf4j.Logger
import java.nio.file.Path
import java.time.Duration
import java.time.Instant
import java.util.concurrent.atomic.AtomicInteger

class SpockTraceTest {
    private val specPath: Path = Path.of("../../../examples/stock_ledger.spock").toAbsolutePath().normalize()

    private data class LedgerState(val free: Int, val held: Int)

    private class Ledger(initialFree: Int, private val log: Logger, private val dropCredit: Boolean = false) {
        var free: Int = initialFree
            private set
        var held: Int = 0
            private set

        init {
            log.atInfo().addKeyValue("free", free).addKeyValue("held", held).log("init")
        }

        fun reserve() {
            free -= 1
            held += 1
            log.atInfo().addKeyValue("free", free).addKeyValue("held", held).log("reserve")
        }

        fun cancel() {
            held -= 1
            if (!dropCredit) free += 1
            log.atInfo().addKeyValue("free", free).addKeyValue("held", held).log("cancel")
        }
    }

    @Test
    fun slf4jFluentHookConformsWithStrictDefaults() {
        val tracker = CoverageTracker()
        spockTrace(specPath, SpockOptions(model = "conserved", coverage = tracker)) { rec ->
            val ledger = Ledger(2, rec.logger("warehouse"))
            ledger.reserve()
            ledger.cancel()
        }
        tracker.assertCoverage(
            CoverageRequirement(requireAllActions = true, requireAllFields = true, maxStutters = 0),
        )
    }

    @Test
    fun slf4jClassicMapAndStartAsInitConform() {
        spockTrace(specPath, SpockOptions(model = "conserved")) { rec ->
            val log = rec.logger("classic")
            log.info("start", mapOf("free" to 2, "held" to 0))
            log.info("reserve", mapOf("free" to 1, "held" to 1))
            log.info("cancel", mapOf("free" to 2, "held" to 0))
        }
    }

    @Test
    fun slf4jMapperTranslatesProseLogs() {
        spockTrace(specPath, SpockOptions(model = "conserved", init = LedgerState(2, 0))) { rec ->
            val log = rec.logger(
                name = "prose",
                mapper = Slf4jLogMapper { ev ->
                    when {
                        ev.formattedMessage.startsWith("reserved:") ->
                            RecordedEvent.Step("reserve", LedgerState(ev.arguments[0] as Int, ev.arguments[1] as Int))
                        ev.formattedMessage.startsWith("canceled:") ->
                            RecordedEvent.Step("cancel", LedgerState(ev.arguments[0] as Int, ev.arguments[1] as Int))
                        else -> null // ignore unrelated log lines
                    }
                },
            )
            log.info("server booting up")
            log.info("reserved: free={} held={}", 1, 1)
            log.debug("heartbeat ok")
            log.info("canceled: free={} held={}", 2, 0)
        }
    }

    @Test
    fun slf4jAutoSanitizesNonJsonValues() {
        spockTrace(specPath, SpockOptions(model = "conserved")) { rec ->
            val log = rec.logger("noisy")
            log.atInfo()
                .addKeyValue("free", AtomicInteger(2))
                .addKeyValue("held", 0)
                .addKeyValue("badFloat", Double.NaN)
                .addKeyValue("thread", Thread.currentThread())
                .addKeyValue("err", RuntimeException("boom"))
                .addKeyValue("fn", Any::class.java)
                .addKeyValue("lambda", { x: Int -> x + 1 } as Any)
                .log("init")
            log.atInfo().addKeyValue("free", 1).addKeyValue("held", 1).log("reserve")
            log.atInfo().addKeyValue("free", 2).addKeyValue("held", 0).log("cancel")
        }
    }

    @Test
    fun dataClassAndImmutableSnapshotRecording() {
        val mutable = mutableMapOf<String, Any>("free" to 2, "held" to 0)
        val trace = Trace(mutable)
        // Mutating the map after recording must not alter the recorded snapshot.
        mutable["free"] = 999
        trace.step("reserve", LedgerState(1, 1))
        trace.step("cancel", LedgerState(2, 0))

        val report = SpockTrace.assertConforms(trace, specPath, SpockOptions(model = "conserved"))
        assertTrue(report.matches)
        assertEquals(3, report.matched)
        assertEquals(3, report.states)
    }

    @Test
    fun divergenceReportHasRichWhyAndTraceDiagnostics() {
        val err = assertThrows(SpockConformanceException::class.java) {
            spockTrace(specPath, SpockOptions(model = "conserved")) { rec ->
                val ledger = Ledger(2, rec.logger(), dropCredit = true)
                ledger.reserve()
                ledger.cancel()
            }
        }
        val report = err.report!!
        assertEquals(SpockTrace.EXIT_DIVERGES, report.exitCode)
        assertEquals("diverges", report.outcome.kind)
        assertEquals(3, report.outcome.line)
        assertTrue(report.outcome.misses.isNotEmpty())

        val summary = err.message!!
        assertTrue(summary.contains("trace diverges from"), summary)
        assertTrue(summary.contains("at line 3 (2/3 states matched)"), summary)
        assertTrue(summary.contains("why:"), summary)
        assertTrue(summary.contains("spec expects 2, observed 1"), summary)
        assertTrue(summary.contains("trace:"), summary)
        assertTrue(summary.contains("State::reserve"), summary)
        assertTrue(summary.contains("3  x diverges here"), summary)
    }

    @Test
    fun lostUnitInvariantViolationHasRichTraceDiagnostic() {
        val err = assertThrows(SpockConformanceException::class.java) {
            spockTrace(specPath, SpockOptions(model = "lost_unit")) { rec ->
                val ledger = Ledger(2, rec.logger(), dropCredit = true)
                ledger.reserve()
                ledger.cancel()
            }
        }
        val report = err.report!!
        assertEquals(SpockTrace.EXIT_INVARIANT, report.exitCode)
        assertEquals("invariant", report.outcome.kind)
        assertEquals("State::conservation", report.outcome.name)
        assertEquals(3, report.outcome.line)

        val summary = err.message!!
        assertTrue(summary.contains("trace violates invariant State::conservation"), summary)
        assertTrue(summary.contains("trace:"), summary)
        assertTrue(summary.contains("<-- invariant violated"), summary)
    }

    @Test
    fun strictCoverageDefaultsCatchPartialRunWithHint() {
        val err = assertThrows(SpockConformanceException::class.java) {
            spockTrace(specPath, SpockOptions(model = "conserved")) { rec ->
                val ledger = Ledger(2, rec.logger())
                ledger.reserve()
            }
        }
        val report = err.report!!
        assertEquals(SpockTrace.EXIT_COVERAGE, report.exitCode)
        assertEquals("coverage", report.outcome.kind)

        val summary = err.message!!
        assertTrue(summary.contains("coverage errors:"), summary)
        assertTrue(summary.contains("State::cancel"), summary)
        assertTrue(summary.contains("hint: pass partial = true or fields = false"), summary)
    }

    @Test
    fun partialAndFieldsFalseOptOutsWork() {
        // Partial opt-out: only reserve without cancel
        spockTrace(specPath, SpockOptions(model = "conserved", partial = true)) { rec ->
            val ledger = Ledger(2, rec.logger())
            ledger.reserve()
        }

        // Action-only mode (fields = false): emits empty {} states and skips requireAllFields
        spockTrace(specPath, SpockOptions(model = "conserved", fields = false)) { rec ->
            rec.init()
            rec.step("reserve")
            rec.step("cancel")
        }
    }

    @Test
    fun openTelemetrySpanProcessorCapturesSpansAndEvents() {
        // 1. Span-per-action capture
        spockTrace(specPath, SpockOptions(model = "conserved")) { rec ->
            val provider = SdkTracerProvider.builder()
                .addSpanProcessor(rec.spanProcessor())
                .build()
            val tracer = provider.get("warehouse")
            try {
                tracer.spanBuilder("init").startSpan()
                    .setAttribute("free", 2L).setAttribute("held", 0L).end()
                tracer.spanBuilder("reserve").startSpan()
                    .setAttribute("free", 1L).setAttribute("held", 1L).end()
                tracer.spanBuilder("cancel").startSpan()
                    .setAttribute("free", 2L).setAttribute("held", 0L).end()
            } finally {
                provider.close()
            }
        }

        // 2. Span-event capture on a single lifecycle span
        spockTrace(specPath, SpockOptions(model = "conserved")) { rec ->
            val provider = SdkTracerProvider.builder()
                .addSpanProcessor(rec.spanProcessor(captureEvents = true))
                .build()
            val tracer = provider.get("warehouse-events")
            try {
                val span = tracer.spanBuilder("checkout").startSpan()
                span.addEvent("init", Attributes.of(AttributeKey.longKey("free"), 2L, AttributeKey.longKey("held"), 0L))
                span.addEvent("reserve", Attributes.of(AttributeKey.longKey("free"), 1L, AttributeKey.longKey("held"), 1L))
                span.addEvent("cancel", Attributes.of(AttributeKey.longKey("free"), 2L, AttributeKey.longKey("held"), 0L))
                span.end()
            } finally {
                provider.close()
            }
        }
    }

    @Test
    fun coroutineContextPropagatesAndIsolatesParallelRecorders() = runBlocking {
        val jobs = (1..4).map {
            async(Dispatchers.Default) {
                val rec = SpockRecorder(specPath, SpockOptions(model = "conserved"))
                withSpockRecorder(rec) {
                    assertEquals(rec, currentSpockRecorder())
                    assertEquals(rec, SpockRecorderContext.current())
                    currentSpockRecorder()!!.init(LedgerState(2, 0))

                    withContext(Dispatchers.IO) {
                        assertEquals(rec, SpockRecorderContext.current())
                        SpockRecorderContext.current()!!.step("reserve", LedgerState(1, 1))
                    }

                    withContext(Dispatchers.Default) {
                        assertEquals(rec, currentSpockRecorder())
                        currentSpockRecorder()!!.step("cancel", LedgerState(2, 0))
                    }
                }
                assertNull(SpockRecorderContext.current())
                rec.verify()
            }
        }
        val reports = jobs.awaitAll()
        assertTrue(reports.all { it.matches })
    }

    @Test
    fun exceptionInBlockIsNotMaskedByConformanceCheck() {
        val ex = assertThrows(IllegalStateException::class.java) {
            spockTrace(specPath, SpockOptions(model = "conserved")) { _ ->
                throw IllegalStateException("application assertion failed")
            }
        }
        assertEquals("application assertion failed", ex.message)
    }

    @Test
    fun explicitTraceRejectsNonFiniteFloatAndMissingBinaryThrowsProtocolError() {
        val trace = Trace()
        assertThrows(IllegalArgumentException::class.java) {
            trace.init(mapOf("free" to Double.NaN, "held" to 0))
        }
        assertThrows(SpockProtocolException::class.java) {
            SpockTrace.check(
                Trace(LedgerState(2, 0)),
                specPath,
                SpockOptions(model = "conserved", spockBin = Path.of("/nonexistent/spock")),
            )
        }
        assertThrows(SpockProtocolException::class.java) {
            SpockTrace.check(Trace(), specPath, SpockOptions(model = "conserved"))
        }
    }

    @Test
    fun jsonSanitizerHandlesCommonJvmTypes() {
        val clean = JsonSanitizer.sanitizeMap(
            mapOf(
                "ts" to Instant.EPOCH,
                "dur" to Duration.ofSeconds(5),
                "count" to AtomicInteger(3),
                "nan" to Double.NaN,
                "err" to RuntimeException("drop me"),
            ),
        )
        assertEquals("1970-01-01T00:00:00Z", clean["ts"])
        assertEquals("PT5S", clean["dur"])
        assertEquals(3, clean["count"])
        assertFalse(clean.containsKey("nan"))
        assertFalse(clean.containsKey("err"))
    }

    @Test
    fun withLockSerializesStateUpdatesAndSteps() {
        spockTrace(specPath, SpockOptions(model = "conserved", init = LedgerState(2, 0))) { rec ->
            var free = 2
            var held = 0
            rec.withLock {
                free -= 1
                held += 1
                step("reserve", LedgerState(free, held))
            }
            rec.withLock {
                free += 1
                held -= 1
                step("cancel", LedgerState(free, held))
            }
        }
    }
}
