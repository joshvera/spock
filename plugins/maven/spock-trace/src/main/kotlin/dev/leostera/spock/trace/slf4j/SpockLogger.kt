package dev.leostera.spock.trace.slf4j

import dev.leostera.spock.trace.JsonSanitizer
import dev.leostera.spock.trace.RecordedEvent
import dev.leostera.spock.trace.SpockRecorder
import org.slf4j.MDC
import org.slf4j.Marker
import org.slf4j.event.KeyValuePair
import org.slf4j.event.Level
import org.slf4j.event.LoggingEvent
import org.slf4j.helpers.AbstractLogger
import org.slf4j.helpers.MessageFormatter
import org.slf4j.spi.LoggingEventAware

/** Normalized SLF4J log event passed to a custom [Slf4jLogMapper]. */
data class Slf4jLogEvent(
    val loggerName: String,
    val level: Level,
    val message: String,
    val formattedMessage: String,
    val keyValues: Map<String, Any?>,
    val arguments: List<Any?>,
    val markers: List<String>,
    val mdc: Map<String, String>,
    val throwable: Throwable?,
)

/**
 * Translates an SLF4J log record into a [RecordedEvent] for a [SpockRecorder].
 * Return `null` to ignore unrelated log lines.
 */
fun interface Slf4jLogMapper {
    fun map(event: Slf4jLogEvent): RecordedEvent?
}

/**
 * Zero-annotation SLF4J 2.x / 1.x `org.slf4j.Logger` backed by a [SpockRecorder].
 *
 * Captures:
 * - SLF4J 2.x fluent structured logging:
 *   `log.atInfo().addKeyValue("free", 1).addKeyValue("held", 1).log("reserve")`
 * - SLF4J 1.x structured map argument:
 *   `log.info("reserve", mapOf("free" to 1, "held" to 1))`
 * - Optional MDC key/values when `includeMdc = true`
 * - Arbitrary prose logs via a custom [Slf4jLogMapper]
 *
 * All attribute values are automatically sanitized: non-JSON-encodable objects
 * (threads, sockets, throwables, lambdas, non-finite numbers) are safely dropped.
 * Completely isolated per recorder and safe for concurrent / parallel tests.
 */
class SpockLogger(
    private val recorder: SpockRecorder,
    loggerName: String = "spock",
    private val minLevel: Level = Level.DEBUG,
    private val includeMdc: Boolean = false,
    private val mapper: Slf4jLogMapper? = null,
) : AbstractLogger(), LoggingEventAware {

    init {
        this.name = loggerName
    }

    private fun isLevelEnabled(level: Level): Boolean = level.toInt() >= minLevel.toInt()

    override fun isTraceEnabled(): Boolean = isLevelEnabled(Level.TRACE)
    override fun isTraceEnabled(marker: Marker?): Boolean = isTraceEnabled()
    override fun isDebugEnabled(): Boolean = isLevelEnabled(Level.DEBUG)
    override fun isDebugEnabled(marker: Marker?): Boolean = isDebugEnabled()
    override fun isInfoEnabled(): Boolean = isLevelEnabled(Level.INFO)
    override fun isInfoEnabled(marker: Marker?): Boolean = isInfoEnabled()
    override fun isWarnEnabled(): Boolean = isLevelEnabled(Level.WARN)
    override fun isWarnEnabled(marker: Marker?): Boolean = isWarnEnabled()
    override fun isErrorEnabled(): Boolean = isLevelEnabled(Level.ERROR)
    override fun isErrorEnabled(marker: Marker?): Boolean = isErrorEnabled()

    override fun getFullyQualifiedCallerName(): String = SpockLogger::class.java.name

    override fun log(event: LoggingEvent) {
        val level = event.level ?: Level.INFO
        if (!isLevelEnabled(level) || recorder.isClosed) return

        val msg = event.message.orEmpty()
        val args = event.argumentArray?.toList().orEmpty()
        val formatted = if (args.isEmpty()) msg else MessageFormatter.basicArrayFormat(msg, args.toTypedArray()).orEmpty()
        val markers = event.markers?.map { it.name }.orEmpty()
        val kvPairs = event.keyValuePairs.orEmpty()

        dispatch(
            level = level,
            message = msg,
            formattedMessage = formatted,
            keyValuePairs = kvPairs,
            arguments = args,
            markers = markers,
            throwable = event.throwable,
        )
    }

    override fun handleNormalizedLoggingCall(
        level: Level,
        marker: Marker?,
        messagePattern: String?,
        arguments: Array<out Any?>?,
        throwable: Throwable?,
    ) {
        if (!isLevelEnabled(level) || recorder.isClosed) return
        val msg = messagePattern.orEmpty()
        val args = arguments?.toList().orEmpty()
        val formatted = if (args.isEmpty()) msg else MessageFormatter.basicArrayFormat(msg, arguments).orEmpty()
        val markers = if (marker != null) listOf(marker.name) else emptyList()

        dispatch(
            level = level,
            message = msg,
            formattedMessage = formatted,
            keyValuePairs = emptyList(),
            arguments = args,
            markers = markers,
            throwable = throwable,
        )
    }

    private fun dispatch(
        level: Level,
        message: String,
        formattedMessage: String,
        keyValuePairs: List<KeyValuePair>,
        arguments: List<Any?>,
        markers: List<String>,
        throwable: Throwable?,
    ) {
        val mdcMap: Map<String, String> = if (includeMdc) {
            MDC.getCopyOfContextMap()?.toMap().orEmpty()
        } else {
            emptyMap()
        }

        val rawAttrs = LinkedHashMap<String, Any?>()
        if (includeMdc) {
            rawAttrs.putAll(mdcMap)
        }
        // Support SLF4J 1.x style: log.info("reserve", mapOf("free" to 1, "held" to 1))
        if (keyValuePairs.isEmpty() && arguments.size == 1 && !message.contains("{}") && arguments[0] is Map<*, *>) {
            val map = arguments[0] as Map<*, *>
            for ((k, v) in map) {
                if (k != null) rawAttrs[k.toString()] = v
            }
        }
        for (kv in keyValuePairs) {
            if (!kv.key.isNullOrEmpty()) {
                rawAttrs[kv.key] = kv.value
            }
        }

        val sanitizedAttrs = if (recorder.actionsOnly) emptyMap() else JsonSanitizer.sanitizeMap(rawAttrs)

        val customMapper = mapper
        if (customMapper != null) {
            val ev = Slf4jLogEvent(
                loggerName = name,
                level = level,
                message = message,
                formattedMessage = formattedMessage,
                keyValues = sanitizedAttrs,
                arguments = arguments,
                markers = markers,
                mdc = mdcMap,
                throwable = throwable,
            )
            val mapped = customMapper.map(ev) ?: return
            recorder.recordSanitized(mapped)
            return
        }

        val event = when {
            message == "init" -> RecordedEvent.Init(sanitizedAttrs)
            message == "start" && recorder.trace.isEmpty() -> RecordedEvent.Init(sanitizedAttrs)
            message == "observe" || message.isEmpty() -> RecordedEvent.Observe(sanitizedAttrs)
            else -> RecordedEvent.Step(message, sanitizedAttrs)
        }
        recorder.recordSanitized(event)
    }
}
