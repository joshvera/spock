package dev.leostera.spock.trace

import dev.leostera.spock.trace.slf4j.Slf4jLogMapper
import dev.leostera.spock.trace.slf4j.SpockLogger
import org.slf4j.Logger
import org.slf4j.event.Level
import java.nio.file.Path
import java.util.concurrent.atomic.AtomicBoolean
import java.util.function.Consumer

/** Structured event returned by custom log, span, or domain-event mappers. */
sealed interface RecordedEvent {
    data class Init(val state: Any = emptyMap<String, Any?>()) : RecordedEvent
    data class Step @JvmOverloads constructor(
        val action: String,
        val state: Any = emptyMap<String, Any?>(),
        val args: List<Any?>? = null,
    ) : RecordedEvent
    data class Observe(val state: Any = emptyMap<String, Any?>()) : RecordedEvent
}

/**
 * Stateful, thread-safe trace recorder tied to a Spock spec and [SpockOptions].
 *
 * Enforces strict coverage defaults (`requireAllActions = true`, `requireAllFields = true`,
 * `maxStutters = 0`) when [verify] is called, unless `options.partial == true`.
 *
 * Supports:
 * - Zero-annotation production logging via [logger] (`org.slf4j.Logger`)
 * - OpenTelemetry span capture via `recorder.spanProcessor()`
 * - Kotlin coroutine propagation via `recorder.asCoroutineElement()` / `withSpockRecorder`
 * - Domain event-listener adaptation via [onEvent] (Resilience4j, Ktor, Ratis, etc.)
 * - Explicit state recording via [init], [step], [observe] with `Map`, `data class`, or `record`
 */
class SpockRecorder @JvmOverloads constructor(
    val spec: Path,
    val options: SpockOptions = SpockOptions(),
) : AutoCloseable {

    constructor(spec: String, options: SpockOptions = SpockOptions()) : this(Path.of(spec), options)

    val trace: Trace = Trace()
    val actionsOnly: Boolean = !options.fields

    private val closed = AtomicBoolean(false)
    private val aborted = AtomicBoolean(false)
    private val verified = AtomicBoolean(false)
    private val callbackLock = Any()

    init {
        if (options.init != null) {
            val seed = if (actionsOnly) emptyMap<String, Any?>() else options.init
            trace.init(seed)
        }
    }

    val isClosed: Boolean
        get() = closed.get()

    /**
     * Runs [block] while holding this recorder's serialization lock, useful when
     * multi-threaded callbacks (Netty, Raft, Resilience4j, Coroutines) must snapshot
     * mutable state and emit one or more trace steps atomically in causal order.
     */
    fun <T> withLock(block: SpockRecorder.() -> T): T = synchronized(callbackLock) {
        this.block()
    }

    /** Record the initial state observation. */
    @JvmOverloads
    fun init(state: Any = emptyMap<String, Any?>()): SpockRecorder {
        if (closed.get()) return this
        trace.init(if (actionsOnly) emptyMap<String, Any?>() else state)
        return this
    }

    /** Record a named action and post-state observation. */
    @JvmOverloads
    fun step(action: String, state: Any = emptyMap<String, Any?>(), args: List<Any?>? = null): SpockRecorder {
        if (closed.get()) return this
        trace.step(action, if (actionsOnly) emptyMap<String, Any?>() else state, args)
        return this
    }

    /** Record a named action and post-state observation with vararg arguments. */
    fun step(action: String, state: Any, vararg args: Any?): SpockRecorder {
        if (closed.get()) return this
        trace.step(action, if (actionsOnly) emptyMap<String, Any?>() else state, args.toList())
        return this
    }

    /** Record an unlabeled state observation. */
    @JvmOverloads
    fun observe(state: Any = emptyMap<String, Any?>()): SpockRecorder {
        if (closed.get()) return this
        trace.observe(if (actionsOnly) emptyMap<String, Any?>() else state)
        return this
    }

    /** Record a [RecordedEvent] with auto-sanitization (used by SLF4J, OTel, and event hooks). */
    fun recordSanitized(event: RecordedEvent) {
        if (closed.get()) return
        when (event) {
            is RecordedEvent.Init -> trace.recordInit(
                if (actionsOnly) emptyMap<String, Any?>() else event.state,
                sanitize = true,
            )
            is RecordedEvent.Step -> trace.recordStep(
                event.action,
                if (actionsOnly) emptyMap<String, Any?>() else event.state,
                event.args,
                sanitize = true,
            )
            is RecordedEvent.Observe -> trace.recordObserve(
                if (actionsOnly) emptyMap<String, Any?>() else event.state,
                sanitize = true,
            )
        }
    }

    /**
     * Returns an `org.slf4j.Logger` backed by this recorder.
     * Safe for parallel tests: no global SLF4J state is mutated.
     */
    @JvmOverloads
    fun logger(
        name: String = "spock",
        minLevel: Level = Level.DEBUG,
        includeMdc: Boolean = false,
        mapper: Slf4jLogMapper? = null,
    ): Logger = SpockLogger(
        recorder = this,
        loggerName = name,
        minLevel = minLevel,
        includeMdc = includeMdc,
        mapper = mapper,
    )

    /**
     * Adapts any domain event listener / callback (e.g. Resilience4j `EventConsumer`,
     * Ktor `Events.subscribe`, Apache Ratis `EventApi`) into this recorder.
     */
    fun <T> onEvent(mapper: (T) -> RecordedEvent?): (T) -> Unit = { payload ->
        if (!closed.get()) {
            mapper(payload)?.let { recordSanitized(it) }
        }
    }

    /** Java-friendly `Consumer<T>` overload for domain event publishers. */
    fun <T> eventConsumer(mapper: java.util.function.Function<T, RecordedEvent?>): Consumer<T> =
        Consumer { payload ->
            if (!closed.get()) {
                mapper.apply(payload)?.let { recordSanitized(it) }
            }
        }

    /** Marks this recorder aborted so [close] does not run conformance checking. */
    fun abort() {
        aborted.set(true)
        closed.set(true)
    }

    /**
     * Runs `spock trace` with the configured [options] (applying strict defaults unless `partial = true`)
     * and returns the [TraceReport] without throwing on divergence/invariant/coverage failure.
     */
    fun check(): TraceReport {
        closed.set(true)
        return SpockTrace.check(trace, spec, options.withStrictDefaults())
    }

    /**
     * Closes recording and asserts conformance against [spec] with strict coverage defaults
     * (unless `options.partial == true`).
     */
    fun verify(): TraceReport {
        closed.set(true)
        verified.set(true)
        return SpockTrace.assertConforms(trace, spec, options)
    }

    override fun close() {
        closed.set(true)
        if (!aborted.get() && !verified.get()) {
            verify()
        }
    }
}

/**
 * Runs [block] with a fresh [SpockRecorder] and automatically verifies conformance
 * when [block] completes normally. If [block] throws, verification is skipped so
 * normal test exceptions are never masked.
 */
fun <T> spockTrace(
    spec: Path,
    options: SpockOptions = SpockOptions(),
    block: (SpockRecorder) -> T,
): T {
    val recorder = SpockRecorder(spec, options)
    var thrown: Throwable? = null
    return try {
        block(recorder)
    } catch (t: Throwable) {
        thrown = t
        recorder.abort()
        throw t
    } finally {
        if (thrown == null) {
            recorder.verify()
        }
    }
}

fun <T> spockTrace(
    spec: String,
    model: String? = null,
    partial: Boolean = false,
    fields: Boolean = true,
    init: Any? = null,
    coverage: CoverageTracker? = null,
    block: (SpockRecorder) -> T,
): T = spockTrace(
    spec = Path.of(spec),
    options = SpockOptions(
        model = model,
        partial = partial,
        fields = fields,
        init = init,
        coverage = coverage,
    ),
    block = block,
)
