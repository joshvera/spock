package dev.leostera.spock.trace.otel

import dev.leostera.spock.trace.JsonSanitizer
import dev.leostera.spock.trace.RecordedEvent
import dev.leostera.spock.trace.SpockRecorder
import io.opentelemetry.api.common.Attributes
import io.opentelemetry.context.Context
import io.opentelemetry.sdk.trace.ReadWriteSpan
import io.opentelemetry.sdk.trace.ReadableSpan
import io.opentelemetry.sdk.trace.SpanProcessor
import io.opentelemetry.sdk.trace.data.EventData

/**
 * Translates an ended OpenTelemetry [ReadableSpan] into a [RecordedEvent].
 * Return `null` to ignore unrelated spans.
 */
fun interface SpanMapper {
    fun map(span: ReadableSpan): RecordedEvent?
}

/**
 * Translates an OpenTelemetry span [EventData] into a [RecordedEvent].
 * Return `null` to ignore unrelated span events.
 */
fun interface SpanEventMapper {
    fun map(span: ReadableSpan, event: EventData): RecordedEvent?
}

/**
 * Zero-annotation OpenTelemetry [SpanProcessor] backed by a [SpockRecorder].
 *
 * Attach directly to an `SdkTracerProvider`:
 * ```kotlin
 * val provider = SdkTracerProvider.builder()
 *     .addSpanProcessor(recorder.spanProcessor())
 *     .build()
 * ```
 *
 * By default (`captureEvents = false`), each ended span maps its `span.name` to a Spock action
 * (`"init"`, `"start"` when trace is empty, `"observe"`, or step name) and its attributes to state.
 *
 * When `captureEvents = true`, span events recorded via `span.addEvent("reserve", attrs)` are
 * emitted in order instead (useful when a single lifecycle span emits multiple state transitions).
 */
class SpockSpanProcessor @JvmOverloads constructor(
    private val recorder: SpockRecorder,
    private val captureEvents: Boolean = false,
    private val spanMapper: SpanMapper? = null,
    private val eventMapper: SpanEventMapper? = null,
) : SpanProcessor {

    override fun onStart(parentContext: Context, span: ReadWriteSpan) {
        // Recorded on span completion so all post-action attributes & events are present.
    }

    override fun isStartRequired(): Boolean = false

    override fun onEnd(span: ReadableSpan) {
        if (recorder.isClosed) return
        if (captureEvents) {
            val data = span.toSpanData()
            for (ev in data.events) {
                val mapped = if (eventMapper != null) {
                    eventMapper.map(span, ev)
                } else {
                    defaultMap(ev.name, ev.attributes)
                }
                if (mapped != null) {
                    recorder.recordSanitized(mapped)
                }
            }
            return
        }

        val mapped = if (spanMapper != null) {
            spanMapper.map(span)
        } else {
            val data = span.toSpanData()
            defaultMap(data.name, data.attributes)
        }
        if (mapped != null) {
            recorder.recordSanitized(mapped)
        }
    }

    override fun isEndRequired(): Boolean = true

    private fun defaultMap(name: String, attributes: Attributes): RecordedEvent {
        val state = if (recorder.actionsOnly) emptyMap() else attributesToSanitizedMap(attributes)
        return when {
            name == "init" -> RecordedEvent.Init(state)
            name == "start" && recorder.trace.isEmpty() -> RecordedEvent.Init(state)
            name == "observe" || name.isEmpty() -> RecordedEvent.Observe(state)
            else -> RecordedEvent.Step(name, state)
        }
    }

    companion object {
        @JvmStatic
        fun attributesToSanitizedMap(attributes: Attributes): Map<String, Any?> {
            val raw = LinkedHashMap<String, Any?>()
            attributes.forEach { key, value ->
                raw[key.key] = value
            }
            return JsonSanitizer.sanitizeMap(raw)
        }
    }
}

/** Creates an OpenTelemetry [SpockSpanProcessor] wired to this [SpockRecorder]. */
fun SpockRecorder.spanProcessor(
    captureEvents: Boolean = false,
    spanMapper: SpanMapper? = null,
    eventMapper: SpanEventMapper? = null,
): SpockSpanProcessor = SpockSpanProcessor(
    recorder = this,
    captureEvents = captureEvents,
    spanMapper = spanMapper,
    eventMapper = eventMapper,
)
