package dev.leostera.spock.trace

import com.google.gson.JsonArray
import com.google.gson.JsonElement
import com.google.gson.JsonObject
import com.google.gson.JsonParser
import java.io.BufferedReader
import java.io.BufferedWriter
import java.io.InputStreamReader
import java.io.OutputStreamWriter
import java.io.Reader
import java.io.Writer
import java.nio.charset.StandardCharsets

/** Context delivered to [SpockDriver.reset] at the start of each `mode = drive` run. */
data class DriveResetContext(
    val run: Int,
    val seed: Long,
    val faults: JsonObject = JsonObject(),
)

/** Outcome returned by [SpockDriver.step] in `mode = drive`. */
enum class DriveOutcome(val wireName: String) {
    TOOK("took"),
    REFUSED("refused"),
    UNSUPPORTED("unsupported"),
}

/**
 * Reply returned from [SpockDriver.step].
 *
 * - [state]: independently observed post-state (serialized as a JSON object).
 * - [outcome]: `"took"` (default), `"refused"`, or `"unsupported"`.
 * - [saw]: optional list of intermediate states observed mid-step.
 */
data class DriveStepResult(
    val state: Any,
    val outcome: DriveOutcome = DriveOutcome.TOOK,
    val saw: List<Any> = emptyList(),
)

/** Error thrown by a [SpockDriver] and forwarded to `spock test` as `{"error":"..."}`. */
class SpockDriveException(message: String) : RuntimeException(message)

/**
 * Implementation target driven by `spock test` (`mode = drive`).
 *
 * Implement [reset] to reinitialize the system under test and return its initial state,
 * and [step] to apply an action and return the independently observed post-state.
 */
interface SpockDriver {
    fun reset(context: DriveResetContext): Any
    fun step(action: String, args: List<JsonElement>): DriveStepResult
}

/**
 * Runs the line-delimited JSON stdio loop compatible with `spock test` (`mode = drive`).
 *
 * Wire protocol:
 * - `-> {"op":"reset","run":0,"seed":1,"faults":{}}` -> `{"state":{...}}`
 * - `-> {"op":"step","action":"State::reserve","args":[...]}` -> `{"outcome":"took","state":{...}}`
 * - `-> {"op":"quit"}` -> exits cleanly
 */
object SpockDrive {
    /** Runs [driver] over `System.in` / `System.out` until `{"op":"quit"}` or EOF. */
    @JvmStatic
    @JvmOverloads
    fun run(driver: SpockDriver, stripActionPrefix: Boolean = true) {
        val reader = BufferedReader(InputStreamReader(System.`in`, StandardCharsets.UTF_8))
        val writer = BufferedWriter(OutputStreamWriter(System.out, StandardCharsets.UTF_8))
        serve(driver, reader, writer, stripActionPrefix)
    }

    /** Runs [driver] over custom [reader] and [writer] streams (ideal for unit tests). */
    @JvmStatic
    @JvmOverloads
    fun serve(
        driver: SpockDriver,
        reader: Reader,
        writer: Writer,
        stripActionPrefix: Boolean = true,
    ) {
        val br = if (reader is BufferedReader) reader else BufferedReader(reader)
        val gson = JsonSanitizer.gson

        while (true) {
            val rawLine = br.readLine() ?: break
            val trimmed = rawLine.trim()
            if (trimmed.isEmpty()) continue

            val reply: JsonObject = try {
                val parsed = JsonParser.parseString(trimmed)
                if (!parsed.isJsonObject) {
                    errorObj("invalid command: expected JSON object")
                } else {
                    val cmd = parsed.asJsonObject
                    val op = cmd.get("op")?.takeIf { it.isJsonPrimitive }?.asString ?: ""
                    when (op) {
                        "quit" -> return
                        "reset" -> {
                            val run = cmd.get("run")?.takeIf { it.isJsonPrimitive }?.asInt ?: 0
                            val seed = cmd.get("seed")?.takeIf { it.isJsonPrimitive }?.asLong ?: 0L
                            val faults = cmd.get("faults")?.takeIf { it.isJsonObject }?.asJsonObject
                                ?: JsonObject()
                            val state = driver.reset(DriveResetContext(run, seed, faults))
                            JsonObject().apply {
                                add("state", JsonSanitizer.encodeStateObject(state, sanitize = false))
                            }
                        }
                        "step" -> {
                            val rawAction = cmd.get("action")?.takeIf { it.isJsonPrimitive }?.asString
                                ?: throw SpockDriveException("missing action field")
                            val action = if (stripActionPrefix) {
                                rawAction.substringAfterLast("::")
                            } else {
                                rawAction
                            }
                            val argsArr = cmd.get("args")?.takeIf { it.isJsonArray }?.asJsonArray
                                ?: JsonArray()
                            val argsList = List(argsArr.size()) { idx -> argsArr.get(idx) }
                            val result = driver.step(action, argsList)
                            JsonObject().apply {
                                addProperty("outcome", result.outcome.wireName)
                                add("state", JsonSanitizer.encodeStateObject(result.state, sanitize = false))
                                if (result.saw.isNotEmpty()) {
                                    val sawArr = JsonArray()
                                    for (mid in result.saw) {
                                        sawArr.add(JsonSanitizer.encodeStateObject(mid, sanitize = false))
                                    }
                                    add("saw", sawArr)
                                }
                            }
                        }
                        else -> errorObj("unknown op: $op")
                    }
                }
            } catch (err: Exception) {
                errorObj(err.message ?: err.javaClass.simpleName)
            }

            writer.write(gson.toJson(reply))
            writer.write('\n'.code)
            writer.flush()
        }
    }

    private fun errorObj(message: String): JsonObject =
        JsonObject().apply { addProperty("error", message) }
}
