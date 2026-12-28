package dev.leostera.spock.trace

import com.google.gson.JsonElement
import com.google.gson.JsonObject
import com.google.gson.JsonParser
import java.io.BufferedWriter
import java.io.Closeable
import java.io.File
import java.io.OutputStreamWriter
import java.io.RandomAccessFile
import java.io.Writer
import java.nio.charset.StandardCharsets

/** Chaos intensity presets understood by the Spock DST host control plane. */
enum class DstIntensity(val wireName: String) {
    LOW("low"),
    MEDIUM("medium"),
    HIGH("high"),
}

/**
 * Environment helpers reading `SPOCK_SEED`, `SPOCK_STEPS`, and `SPOCK_FAULTS`
 * injected by `spock test` (`mode = dst`).
 */
object DstEnv {
    const val CTL_PATH: String = "/dev/spock_ctl"

    @JvmStatic
    @JvmOverloads
    fun seed(defaultSeed: Long = 0L, env: Map<String, String> = System.getenv()): Long =
        env["SPOCK_SEED"]?.trim()?.toLongOrNull() ?: defaultSeed

    @JvmStatic
    @JvmOverloads
    fun steps(defaultSteps: Int = 50, env: Map<String, String> = System.getenv()): Int =
        env["SPOCK_STEPS"]?.trim()?.toIntOrNull()?.takeIf { it > 0 } ?: defaultSteps

    @JvmStatic
    @JvmOverloads
    fun faults(env: Map<String, String> = System.getenv()): Map<String, Int> {
        val raw = env["SPOCK_FAULTS"]?.trim() ?: return emptyMap()
        if (raw.isEmpty()) return emptyMap()
        return try {
            val obj = JsonParser.parseString(raw).asJsonObject
            val out = LinkedHashMap<String, Int>()
            for ((k, v) in obj.entrySet()) {
                if (v.isJsonPrimitive && v.asJsonPrimitive.isNumber) {
                    out[k] = v.asInt
                }
            }
            out
        } catch (_: Exception) {
            emptyMap()
        }
    }

    @JvmStatic
    @JvmOverloads
    fun faultPct(key: String, env: Map<String, String> = System.getenv()): Int =
        (faults(env)[key] ?: 0).coerceIn(0, 100)

    @JvmStatic
    @JvmOverloads
    fun isDst(env: Map<String, String> = System.getenv()): Boolean =
        env.containsKey("SPOCK_SEED") || File(CTL_PATH).exists()
}

/**
 * Deterministic SplitMix64 PRNG seeded from `SPOCK_SEED` with zero OS entropy.
 *
 * Output sequence is bit-identical to `spock_trace::dst::Rng` and `spock-dst-wasm`.
 */
class DstRng(seed: Long) {
    private var state: ULong = seed.toULong() xor GAMMA

    fun nextULong(): ULong {
        state += GAMMA
        var z = state
        z = (z xor (z shr 30)) * MUL1
        z = (z xor (z shr 27)) * MUL2
        return z xor (z shr 31)
    }

    fun nextLong(): Long = nextULong().toLong()

    fun nextInt(bound: Int): Int {
        if (bound <= 0) return 0
        return (nextULong() % bound.toULong()).toInt()
    }

    fun chancePct(pct: Int): Boolean {
        if (pct <= 0) return false
        if (pct >= 100) {
            nextULong()
            return true
        }
        return (nextULong() % 100uL).toInt() < pct
    }

    fun <T> shuffle(items: MutableList<T>) {
        for (i in items.size - 1 downTo 1) {
            val j = nextInt(i + 1)
            val tmp = items[i]
            items[i] = items[j]
            items[j] = tmp
        }
    }

    companion object {
        private const val GAMMA: ULong = 0x9e3779b97f4a7c15uL
        private const val MUL1: ULong = 0xbf58476d1ce4e5b9uL
        private const val MUL2: ULong = 0x94d049bb133111ebuL

        @JvmStatic
        @JvmOverloads
        fun fromEnv(env: Map<String, String> = System.getenv()): DstRng = DstRng(DstEnv.seed(env = env))
    }
}

/** NDJSON trace emitter for `spock test` (`mode = dst`) simulations. */
class DstEmitter @JvmOverloads constructor(
    private val writer: Writer = BufferedWriter(OutputStreamWriter(System.out, StandardCharsets.UTF_8)),
) {
    @Synchronized
    fun emitInit(state: Any) {
        val obj = JsonObject().apply {
            add("state", JsonSanitizer.encodeStateObject(state, sanitize = false))
        }
        writeLine(obj)
    }

    @Synchronized
    @JvmOverloads
    fun emitStep(action: String, state: Any, args: List<Any?> = emptyList()) {
        val obj = JsonObject().apply {
            addProperty("action", action)
            if (args.isNotEmpty()) {
                add("args", JsonSanitizer.encodeArgsArray(args, sanitize = false))
            }
            add("state", JsonSanitizer.encodeStateObject(state, sanitize = false))
        }
        writeLine(obj)
    }

    private fun writeLine(obj: JsonObject) {
        writer.write(JsonSanitizer.gson.toJson(obj))
        writer.write('\n'.code)
        writer.flush()
    }
}

/** Error thrown when a `/dev/spock_ctl` control-plane RPC fails. */
class DstCtlException(val op: String, message: String) : RuntimeException("DstCtl($op): $message")

/**
 * Client for the Spock DST host control plane (`/dev/spock_ctl` JSON-lines protocol).
 */
class DstCtl(
    private val exchange: (String) -> String,
    private val onClose: () -> Unit = {},
) : Closeable {
    @Synchronized
    @JvmOverloads
    fun call(op: String, params: Map<String, JsonElement> = emptyMap()): JsonObject {
        val req = JsonObject().apply {
            addProperty("op", op)
            for ((k, v) in params) add(k, v)
        }
        val replyLine = exchange(JsonSanitizer.gson.toJson(req))
        val parsed = try {
            JsonParser.parseString(replyLine).asJsonObject
        } catch (err: Exception) {
            throw DstCtlException(op, "invalid JSON response: $replyLine")
        }
        val ok = parsed.get("ok")?.takeIf { it.isJsonPrimitive }?.asBoolean == true
        if (!ok) {
            val msg = parsed.get("error")?.takeIf { it.isJsonPrimitive }?.asString
                ?: "control-plane returned ok=false"
            throw DstCtlException(op, msg)
        }
        return parsed
    }

    fun ping(): JsonObject = call("ping")
    fun timeNow(): JsonObject = call("time.now")
    fun timeAdvance(ms: Long): JsonObject =
        call("time.advance", mapOf("ms" to JsonSanitizer.gson.toJsonTree(ms)))
    fun vfsStats(): JsonObject = call("vfs.stats")
    fun vfsPowerLoss(): JsonObject = call("vfs.power_loss")
    fun netStats(): JsonObject = call("net.stats")
    fun netHeal(): JsonObject = call("net.heal")
    fun faultsChaos(intensity: DstIntensity): JsonObject =
        call("faults.chaos", mapOf("intensity" to JsonSanitizer.gson.toJsonTree(intensity.wireName)))
    fun faultsClear(): JsonObject = call("faults.clear")
    fun traceRead(): JsonObject = call("trace.read")
    fun traceClear(): JsonObject = call("trace.clear")

    override fun close() {
        onClose()
    }

    companion object {
        @JvmStatic
        @JvmOverloads
        fun connect(path: String = DstEnv.CTL_PATH): DstCtl {
            val raf = RandomAccessFile(path, "rw")
            return DstCtl(
                exchange = { reqLine ->
                    raf.write((reqLine + "\n").toByteArray(StandardCharsets.UTF_8))
                    val line = raf.readLine()
                        ?: throw DstCtlException("read", "empty response from $path")
                    line
                },
                onClose = { raf.close() },
            )
        }
    }
}
