package example

import com.google.gson.GsonBuilder
import com.google.gson.JsonObject
import com.google.gson.Strictness
import java.nio.file.Path
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import kotlin.test.assertEquals

private val json = GsonBuilder().setStrictness(Strictness.STRICT).create()

enum class StockAction(val wireName: String) {
    RESERVE("reserve"), CANCEL("cancel")
}

// Deliberately stock-ledger-specific: this is a recipe, not a runner-neutral API.
class StockTrace(initial: StockSnapshot) {
    private val records = mutableListOf(json.toJson(mapOf("state" to initial)))

    fun step(action: StockAction, state: StockSnapshot) {
        records += json.toJson(mapOf("action" to action.wireName, "args" to emptyList<Int>(), "state" to state))
    }

    fun ndjson(): String = records.joinToString(separator = "\n", postfix = "\n")
}

enum class TraceOutcome(val wireName: String, val exitCode: Int) {
    MATCHES("matches", 0),
    INVARIANT("invariant", 12),
    STEP_PROPERTY("step_property", 13),
    DIVERGES("diverges", 14),
    COVERAGE("coverage", 16),
    ERROR("error", 150)
}

data class TraceResult(
    val outcome: TraceOutcome,
    val states: Int,
    val matched: Int,
    val line: Int?
) {
    fun assertMatches() {
        assertEquals(TraceOutcome.MATCHES, outcome,
            "spock trace: ${outcome.wireName} (exit ${outcome.exitCode}, line $line, matched $matched/$states)")
    }
}

class SpockTrace(private val executable: String, private val spec: Path) {
    fun check(trace: StockTrace): TraceResult {
        val input = trace.ndjson().toByteArray(Charsets.UTF_8)
        require(input.size <= 4096) { "This small recipe limits input to 4 KiB" }
        val process = ProcessBuilder(
            executable, "trace", spec.toAbsolutePath().toString(), "-",
            "--model", "conserved", "--json"
        ).start()

        // Drain both pipes while the child runs; never merge stderr into JSON stdout.
        Executors.newVirtualThreadPerTaskExecutor().use { readers ->
            val stdout = readers.submit<String> { readOutput(process.inputStream) }
            val stderr = readers.submit<String> { readOutput(process.errorStream) }
            try {
                process.outputStream.use { it.write(input) }
                check(process.waitFor(5, TimeUnit.SECONDS)) { "spock trace timed out" }
                val output = stdout.get(1, TimeUnit.SECONDS)
                val diagnostic = stderr.get(1, TimeUnit.SECONDS)
                return decode(process.exitValue(), output, diagnostic)
            } finally {
                if (process.isAlive) process.destroyForcibly()
                process.waitFor()
            }
        }
    }

    private fun decode(exitCode: Int, output: String, diagnostic: String): TraceResult {
        // Gson parses only the wire JSON; all spec and trace semantics remain in Spock.
        val report = json.fromJson(output, JsonObject::class.java)
            ?: error("Missing Spock JSON report (exit $exitCode): $diagnostic")
        check(report.int("version") == 1) { "Unsupported Spock report version" }
        check(report.string("model") == "conserved") { "Wrong model in Spock report" }
        val outcomeObject = report.getAsJsonObject("outcome")
        val kind = outcomeObject.string("kind")
        val outcome = TraceOutcome.entries.singleOrNull { it.wireName == kind }
            ?: error("Unknown Spock outcome: $kind")
        check(exitCode == outcome.exitCode) { "Spock exit $exitCode contradicts $kind" }
        val states = report.int("states")
        val matched = report.int("matched")
        check(states >= 0 && matched in 0..states) { "Invalid Spock state counts" }
        val line = when (outcome) {
            TraceOutcome.DIVERGES, TraceOutcome.INVARIANT, TraceOutcome.STEP_PROPERTY ->
                outcomeObject.int("line").also { check(it > 0) }
            else -> null
        }
        return TraceResult(outcome, states, matched, line)
    }
}

private fun JsonObject.int(name: String): Int {
    val value = getAsJsonPrimitive(name)
    check(value.isNumber) { "$name must be a JSON number" }
    return value.asBigDecimal.intValueExact()
}

private fun JsonObject.string(name: String): String {
    val value = getAsJsonPrimitive(name)
    check(value.isString) { "$name must be a JSON string" }
    return value.asString
}

private fun readOutput(stream: java.io.InputStream): String = stream.use {
    val bytes = it.readNBytes(65_537)
    check(bytes.size <= 65_536) { "Spock output exceeds this recipe's 64 KiB limit" }
    String(bytes, Charsets.UTF_8)
}
