package dev.leostera.spock.trace

import com.google.gson.JsonObject

/**
 * Records observed states and actions for a single execution attempt.
 *
 * Every recorded state is immediately serialized to a JSON line so subsequent
 * mutations to caller-owned maps or objects cannot corrupt recorded history.
 *
 * States may be a [Map], a Kotlin `data class`, a Java `record`, or any object
 * that serializes to a JSON object. Safe for concurrent use across threads and coroutines.
 */
class Trace() {
    private val lock = Any()
    private val lines = mutableListOf<String>()

    constructor(initialState: Any) : this() {
        init(initialState)
    }

    /** Record the initial state observation. Must be the first record in the trace. */
    fun init(state: Any): Trace = recordInit(state, sanitize = false)

    /** Record a named action and post-state observation. */
    @JvmOverloads
    fun step(action: String, state: Any, args: List<Any?>? = null): Trace =
        recordStep(action, state, args, sanitize = false)

    /** Record a named action and post-state observation with vararg positional arguments. */
    fun step(action: String, state: Any, vararg args: Any?): Trace =
        recordStep(action, state, args.toList(), sanitize = false)

    /** Record an unlabeled state observation, letting `spock trace` infer the action. */
    fun observe(state: Any): Trace = recordObserve(state, sanitize = false)

    internal fun recordInit(state: Any, sanitize: Boolean): Trace {
        val line = encodeLine(action = null, args = null, state = state, sanitize = sanitize)
        synchronized(lock) {
            check(lines.isEmpty()) { "spock-trace: init() must be called before any step or observe" }
            lines.add(line)
        }
        return this
    }

    internal fun recordStep(action: String, state: Any, args: List<Any?>?, sanitize: Boolean): Trace {
        require(action.isNotEmpty()) { "spock-trace: action name must not be empty" }
        val line = encodeLine(action = action, args = args, state = state, sanitize = sanitize)
        synchronized(lock) {
            lines.add(line)
        }
        return this
    }

    internal fun recordObserve(state: Any, sanitize: Boolean): Trace {
        val line = encodeLine(action = null, args = null, state = state, sanitize = sanitize)
        synchronized(lock) {
            lines.add(line)
        }
        return this
    }

    val size: Int
        get() = synchronized(lock) { lines.size }

    fun isEmpty(): Boolean = synchronized(lock) { lines.isEmpty() }

    /** Return the recorded trace encoded as newline-delimited JSON (NDJSON). */
    fun toNdjson(): String = synchronized(lock) {
        if (lines.isEmpty()) "" else lines.joinToString("\n", postfix = "\n")
    }

    companion object {
        private fun encodeLine(action: String?, args: List<Any?>?, state: Any, sanitize: Boolean): String {
            val stateObj = JsonSanitizer.encodeStateObject(state, sanitize)
            val record = JsonObject()
            if (action != null) {
                record.addProperty("action", action)
                if (args != null) {
                    record.add("args", JsonSanitizer.encodeArgsArray(args, sanitize))
                }
            }
            record.add("state", stateObj)
            return JsonSanitizer.gson.toJson(record)
        }
    }
}
