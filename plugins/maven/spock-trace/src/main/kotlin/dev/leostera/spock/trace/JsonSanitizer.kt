package dev.leostera.spock.trace

import com.google.gson.Gson
import com.google.gson.GsonBuilder
import com.google.gson.JsonArray
import com.google.gson.JsonElement
import com.google.gson.JsonNull
import com.google.gson.JsonObject
import com.google.gson.JsonPrimitive
import com.google.gson.JsonSerializer
import java.math.BigDecimal
import java.math.BigInteger
import java.net.URI
import java.nio.file.Path
import java.time.Duration
import java.time.Instant
import java.time.LocalDate
import java.time.LocalDateTime
import java.time.OffsetDateTime
import java.time.ZonedDateTime
import java.util.UUID
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicLong

/**
 * JSON serialization and auto-sanitization helpers for Spock traces.
 *
 * Explicit [Trace] calls validate that numbers are finite and that states serialize
 * to JSON objects. Telemetry/logging hooks ([dev.leostera.spock.trace.slf4j.SpockLogger],
 * [dev.leostera.spock.trace.otel.SpockSpanProcessor]) use [sanitizeMap] / [sanitizeValue]
 * so arbitrary production objects (threads, sockets, lambdas, throwables, non-finite floats)
 * never crash or corrupt trace recording.
 */
internal object JsonSanitizer {
    private const val MAX_DEPTH = 16

    val gson: Gson = GsonBuilder()
        .serializeNulls()
        .registerTypeAdapter(Instant::class.java, JsonSerializer<Instant> { src, _, _ -> JsonPrimitive(src.toString()) })
        .registerTypeAdapter(Duration::class.java, JsonSerializer<Duration> { src, _, _ -> JsonPrimitive(src.toString()) })
        .registerTypeAdapter(LocalDate::class.java, JsonSerializer<LocalDate> { src, _, _ -> JsonPrimitive(src.toString()) })
        .registerTypeAdapter(LocalDateTime::class.java, JsonSerializer<LocalDateTime> { src, _, _ -> JsonPrimitive(src.toString()) })
        .registerTypeAdapter(OffsetDateTime::class.java, JsonSerializer<OffsetDateTime> { src, _, _ -> JsonPrimitive(src.toString()) })
        .registerTypeAdapter(ZonedDateTime::class.java, JsonSerializer<ZonedDateTime> { src, _, _ -> JsonPrimitive(src.toString()) })
        .registerTypeAdapter(UUID::class.java, JsonSerializer<UUID> { src, _, _ -> JsonPrimitive(src.toString()) })
        .registerTypeAdapter(URI::class.java, JsonSerializer<URI> { src, _, _ -> JsonPrimitive(src.toString()) })
        .registerTypeHierarchyAdapter(Path::class.java, JsonSerializer<Path> { src, _, _ -> JsonPrimitive(src.toString()) })
        .registerTypeAdapter(AtomicInteger::class.java, JsonSerializer<AtomicInteger> { src, _, _ -> JsonPrimitive(src.get()) })
        .registerTypeAdapter(AtomicLong::class.java, JsonSerializer<AtomicLong> { src, _, _ -> JsonPrimitive(src.get()) })
        .registerTypeAdapter(AtomicBoolean::class.java, JsonSerializer<AtomicBoolean> { src, _, _ -> JsonPrimitive(src.get()) })
        .create()

    private val DROP = Any()

    fun encodeStateObject(state: Any, sanitize: Boolean): JsonObject {
        val el = if (sanitize) {
            toSanitizedElement(state, 0) ?: JsonObject()
        } else {
            validateFiniteStrict(state, "state", 0)
            toStrictElement(state)
        }
        require(el.isJsonObject) { "spock-trace: state must serialize to a JSON object" }
        return el.asJsonObject
    }

    fun encodeArgsArray(args: List<Any?>, sanitize: Boolean): JsonArray {
        val arr = JsonArray()
        args.forEachIndexed { idx, v ->
            if (sanitize) {
                arr.add(toSanitizedElement(v, 0) ?: JsonNull.INSTANCE)
            } else {
                validateFiniteStrict(v, "args[$idx]", 0)
                arr.add(toStrictElement(v))
            }
        }
        return arr
    }

    /**
     * Sanitizes a key/value map from logging or tracing hooks, dropping any
     * non-JSON-encodable or non-finite values without throwing.
     */
    fun sanitizeMap(raw: Map<String, Any?>): Map<String, Any?> {
        val out = LinkedHashMap<String, Any?>(raw.size)
        for ((k, v) in raw) {
            if (k.isEmpty()) continue
            val clean = sanitizeValue(v, 0)
            if (clean !== DROP) {
                out[k] = clean
            }
        }
        return out
    }

    fun sanitizeEntryValue(value: Any?): Pair<Any?, Boolean> {
        val clean = sanitizeValue(value, 0)
        return if (clean === DROP) null to false else clean to true
    }

    private fun toStrictElement(value: Any?): JsonElement = when (value) {
        null -> JsonNull.INSTANCE
        is JsonElement -> value
        is Map<*, *> -> {
            val obj = JsonObject()
            for ((k, v) in value) {
                if (k != null) {
                    obj.add(k.toString(), toStrictElement(v))
                }
            }
            obj
        }
        is Iterable<*> -> {
            val arr = JsonArray()
            for (v in value) arr.add(toStrictElement(v))
            arr
        }
        is Array<*> -> {
            val arr = JsonArray()
            for (v in value) arr.add(toStrictElement(v))
            arr
        }
        is Enum<*> -> JsonPrimitive(value.name)
        else -> gson.toJsonTree(value)
    }

    private fun validateFiniteStrict(value: Any?, path: String, depth: Int) {
        if (value == null || depth > MAX_DEPTH) return
        when (value) {
            is Double -> require(value.isFinite()) { "spock-trace: $path must be finite (got $value)" }
            is Float -> require(value.isFinite()) { "spock-trace: $path must be finite (got $value)" }
            is Map<*, *> -> value.forEach { (k, v) -> validateFiniteStrict(v, "$path.$k", depth + 1) }
            is Iterable<*> -> value.forEachIndexed { idx, v -> validateFiniteStrict(v, "$path[$idx]", depth + 1) }
            is Array<*> -> value.forEachIndexed { idx, v -> validateFiniteStrict(v, "$path[$idx]", depth + 1) }
            is DoubleArray -> value.forEachIndexed { idx, v ->
                require(v.isFinite()) { "spock-trace: $path[$idx] must be finite (got $v)" }
            }
            is FloatArray -> value.forEachIndexed { idx, v ->
                require(v.isFinite()) { "spock-trace: $path[$idx] must be finite (got $v)" }
            }
        }
    }

    private fun toSanitizedElement(value: Any?, depth: Int): JsonElement? {
        val clean = sanitizeValue(value, depth)
        if (clean === DROP) return null
        return try {
            toStrictElement(clean)
        } catch (_: Throwable) {
            null
        }
    }

    private fun sanitizeValue(value: Any?, depth: Int): Any? {
        if (depth > MAX_DEPTH) return DROP
        return when (value) {
            null -> null
            is Boolean, is Byte, is Short, is Int, is Long, is BigInteger, is BigDecimal, is String -> value
            is Char -> value.toString()
            is Double -> if (value.isFinite()) value else DROP
            is Float -> if (value.isFinite()) value.toDouble() else DROP
            is Enum<*> -> value.name
            is AtomicInteger -> value.get()
            is AtomicLong -> value.get()
            is AtomicBoolean -> value.get()
            is Instant, is Duration, is LocalDate, is LocalDateTime, is OffsetDateTime, is ZonedDateTime,
            is UUID, is URI, is Path -> value.toString()
            is Throwable, is Thread, is Function<*>, is Runnable,
            is java.util.function.Function<*, *>, is java.util.function.Consumer<*>,
            is java.util.function.Supplier<*>, is java.util.function.Predicate<*>,
            is java.io.Closeable, is Class<*> -> DROP
            is JsonElement -> value
            is Map<*, *> -> {
                val out = LinkedHashMap<String, Any?>(value.size)
                for ((k, v) in value) {
                    if (k == null) continue
                    val clean = sanitizeValue(v, depth + 1)
                    if (clean !== DROP) {
                        out[k.toString()] = clean
                    }
                }
                out
            }
            is Iterable<*> -> {
                val out = mutableListOf<Any?>()
                for (item in value) {
                    val clean = sanitizeValue(item, depth + 1)
                    if (clean !== DROP) out.add(clean)
                }
                out
            }
            is Array<*> -> {
                val out = mutableListOf<Any?>()
                for (item in value) {
                    val clean = sanitizeValue(item, depth + 1)
                    if (clean !== DROP) out.add(clean)
                }
                out
            }
            is IntArray -> value.toList()
            is LongArray -> value.toList()
            is BooleanArray -> value.toList()
            is DoubleArray -> value.filter { it.isFinite() }
            is FloatArray -> value.filter { it.isFinite() }.map { it.toDouble() }
            else -> {
                // Attempt to serialize arbitrary data classes / records / POJOs via Gson;
                // drop non-JSON-serializable values (sockets, streams, cyclic graphs, etc.).
                try {
                    val tree = gson.toJsonTree(value)
                    if (containsNonFinite(tree)) DROP else tree
                } catch (_: Throwable) {
                    DROP
                }
            }
        }
    }

    private fun containsNonFinite(el: JsonElement): Boolean = when {
        el.isJsonPrimitive && el.asJsonPrimitive.isNumber -> {
            val d = try { el.asDouble } catch (_: Throwable) { 0.0 }
            !d.isFinite()
        }
        el.isJsonObject -> el.asJsonObject.entrySet().any { containsNonFinite(it.value) }
        el.isJsonArray -> el.asJsonArray.any { containsNonFinite(it) }
        else -> false
    }
}
