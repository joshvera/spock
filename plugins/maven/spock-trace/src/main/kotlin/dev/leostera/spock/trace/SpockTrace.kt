package dev.leostera.spock.trace

import com.google.gson.JsonElement
import com.google.gson.JsonObject
import com.google.gson.JsonParser
import com.google.gson.JsonSyntaxException
import java.io.ByteArrayOutputStream
import java.io.File
import java.io.IOException
import java.io.InputStream
import java.nio.charset.StandardCharsets
import java.nio.file.Files
import java.nio.file.Path
import java.util.concurrent.TimeUnit

/**
 * Low-level subprocess bridge and v1 JSON report validator for `spock trace --json`.
 */
object SpockTrace {
    const val EXIT_MATCHES = 0
    const val EXIT_INVARIANT = 12
    const val EXIT_STEP_PROPERTY = 13
    const val EXIT_DIVERGES = 14
    const val EXIT_COVERAGE = 16
    const val EXIT_CHECKER_ERROR = 150
    const val EXIT_BUDGET = 20

    private const val MAX_STDOUT_BYTES = 4 * 1024 * 1024
    private const val MAX_STDERR_BYTES = 64 * 1024

    private val exitForKind = mapOf(
        "matches" to EXIT_MATCHES,
        "invariant" to EXIT_INVARIANT,
        "step_property" to EXIT_STEP_PROPERTY,
        "diverges" to EXIT_DIVERGES,
        "coverage" to EXIT_COVERAGE,
        "error" to EXIT_CHECKER_ERROR,
    )

    /** Locate the `spock` binary: explicit path -> `SPOCK_BIN` env var -> `PATH`. */
    @JvmStatic
    @JvmOverloads
    fun findBinary(explicit: Path? = null): Path {
        val candidate = explicit ?: System.getenv("SPOCK_BIN")?.takeIf { it.isNotEmpty() }?.let(Path::of)
        if (candidate != null) {
            val abs = candidate.toAbsolutePath().normalize()
            if (!Files.isRegularFile(abs) || !Files.isExecutable(abs)) {
                throw SpockProtocolException("spock binary not found or not executable: $abs")
            }
            return abs
        }
        val exe = if (System.getProperty("os.name").lowercase().contains("win")) "spock.exe" else "spock"
        val pathVar = System.getenv("PATH").orEmpty()
        for (dir in pathVar.split(File.pathSeparatorChar)) {
            if (dir.isEmpty()) continue
            val p = Path.of(dir, exe)
            if (Files.isRegularFile(p) && Files.isExecutable(p)) {
                return p
            }
        }
        throw SpockProtocolException(
            "spock binary not found (install spock-cli, put `spock` on PATH, or set SPOCK_BIN)"
        )
    }

    /**
     * Runs `spock trace` on [trace] against [spec] with the exact flags in [options]
     * (does not implicitly inject strict coverage flags unless requested or via [SpockOptions.withStrictDefaults]).
     */
    @JvmStatic
    @JvmOverloads
    fun check(trace: Trace, spec: Path, options: SpockOptions = SpockOptions()): TraceReport =
        checkNdjson(trace.toNdjson(), spec, options)

    @JvmStatic
    @JvmOverloads
    fun check(trace: Trace, spec: String, options: SpockOptions = SpockOptions()): TraceReport =
        check(trace, Path.of(spec), options)

    /** Runs `spock trace` on raw NDJSON text against [spec]. */
    @JvmStatic
    @JvmOverloads
    fun checkNdjson(ndjson: String, spec: Path, options: SpockOptions = SpockOptions()): TraceReport {
        if (ndjson.isBlank()) {
            throw SpockProtocolException("cannot check an empty trace")
        }
        val bin = findBinary(options.spockBin)
        val specAbs = spec.toAbsolutePath().normalize()
        val cmd = buildArgs(bin, specAbs, options)

        val pb = ProcessBuilder(cmd)
        pb.environment()["NO_COLOR"] = "1"
        val process = try {
            pb.start()
        } catch (err: IOException) {
            throw SpockProtocolException("failed to spawn spock binary: ${err.message}", cause = err)
        }

        var stdoutBytes = ByteArray(0)
        var stderrBytes = ByteArray(0)
        var stdoutErr: IOException? = null
        var stderrErr: IOException? = null

        val outThread = Thread {
            try {
                stdoutBytes = readLimited(process.inputStream, MAX_STDOUT_BYTES)
            } catch (e: IOException) {
                stdoutErr = e
            }
        }.apply { isDaemon = true; start() }

        val errThread = Thread {
            try {
                stderrBytes = readLimited(process.errorStream, MAX_STDERR_BYTES)
            } catch (e: IOException) {
                stderrErr = e
            }
        }.apply { isDaemon = true; start() }

        try {
            process.outputStream.use { out ->
                out.write(ndjson.toByteArray(StandardCharsets.UTF_8))
                out.flush()
            }
        } catch (_: IOException) {
            // Child exited early on a spec or parse error; preserve its JSON report.
        }

        val timeoutMs = options.timeout.toMillis().coerceAtLeast(1)
        val finished = process.waitFor(timeoutMs, TimeUnit.MILLISECONDS)
        if (!finished) {
            process.destroyForcibly()
            process.waitFor(2, TimeUnit.SECONDS)
            throw SpockProtocolException("spock trace timed out after ${timeoutMs}ms")
        }
        outThread.join(2_000)
        errThread.join(2_000)

        stdoutErr?.let { throw SpockProtocolException("failed reading spock stdout: ${it.message}", cause = it) }
        stderrErr?.let { throw SpockProtocolException("failed reading spock stderr: ${it.message}", cause = it) }

        val stdout = String(stdoutBytes, StandardCharsets.UTF_8)
        val stderr = String(stderrBytes, StandardCharsets.UTF_8)
        val report = parseReport(stdout, stderr, process.exitValue(), options.model)
        if (report.matches) {
            options.coverage?.record(report)
        }
        return report
    }

    /**
     * Asserts that [trace] conforms to [spec], applying strict coverage defaults
     * (`requireAllActions = true`, `requireAllFields = true`, `maxStutters = 0`)
     * unless `options.partial == true` or individual flags are explicitly overridden.
     */
    @JvmStatic
    @JvmOverloads
    fun assertConforms(trace: Trace, spec: Path, options: SpockOptions = SpockOptions()): TraceReport {
        val strict = options.withStrictDefaults()
        val report = check(trace, spec, strict)
        if (!report.matches) {
            throw SpockConformanceException(report.summary(), report)
        }
        return report
    }

    @JvmStatic
    @JvmOverloads
    fun assertConforms(trace: Trace, spec: String, options: SpockOptions = SpockOptions()): TraceReport =
        assertConforms(trace, Path.of(spec), options)

    private fun buildArgs(bin: Path, specAbs: Path, options: SpockOptions): List<String> {
        val cmd = mutableListOf(bin.toString(), "trace", specAbs.toString(), "-")
        if (!options.model.isNullOrEmpty()) {
            cmd.add("--model")
            cmd.add(options.model)
        }
        if (options.root != null) {
            cmd.add("--root")
            cmd.add(options.root.toAbsolutePath().normalize().toString())
        }
        if (options.maxStates != null && options.maxStates > 0) {
            cmd.add("--max-states")
            cmd.add(options.maxStates.toString())
        }
        if (options.requireAllActions == true) {
            cmd.add("--require-all-actions")
        }
        if (options.requireActions.isNotEmpty()) {
            cmd.add("--require-actions")
            cmd.add(options.requireActions.joinToString(","))
        }
        if (options.requireAllFields == true) {
            cmd.add("--require-all-fields")
        }
        if (options.requireFields.isNotEmpty()) {
            cmd.add("--require-fields")
            cmd.add(options.requireFields.joinToString(","))
        }
        if (options.maxStutters != null) {
            cmd.add("--max-stutters")
            cmd.add(options.maxStutters.toString())
        }
        cmd.add("--json")
        return cmd
    }

    private fun readLimited(stream: InputStream, limit: Int): ByteArray {
        val out = ByteArrayOutputStream()
        val buf = ByteArray(8192)
        var total = 0
        while (true) {
            val n = stream.read(buf)
            if (n < 0) break
            total += n
            if (total > limit) {
                throw IOException("spock output exceeded $limit bytes")
            }
            out.write(buf, 0, n)
        }
        return out.toByteArray()
    }

    private fun parseReport(stdout: String, stderr: String, exitCode: Int, expectedModel: String?): TraceReport {
        val trimmed = stdout.trim()
        val errText = stderr.trim().let { if (it.length <= 512) it else it.take(512) + "…" }
        if (trimmed.isEmpty()) {
            val suffix = if (errText.isEmpty()) "" else ": $errText"
            throw SpockProtocolException(
                "spock trace exited with status $exitCode and wrote no JSON report$suffix",
                exitCode = exitCode,
                stderr = errText,
            )
        }
        val parsed = try {
            JsonParser.parseString(trimmed)
        } catch (err: JsonSyntaxException) {
            throw SpockProtocolException(
                "spock trace stdout is not valid JSON: ${err.message}",
                exitCode = exitCode,
                stderr = errText,
                cause = err,
            )
        }
        if (!parsed.isJsonObject) {
            throw SpockProtocolException("spock trace report is not a JSON object", exitCode, errText)
        }
        val root = parsed.asJsonObject
        val version = root.intOrNull("version")
        val outObj = root.objOrNull("outcome")
        val rawKind = outObj?.stringOrNull("kind")
        if (version == null || version !in 1..3 || outObj == null || rawKind == null) {
            throw SpockProtocolException("spock trace report missing version 1..3 or outcome.kind", exitCode, errText)
        }
        val kind = if (rawKind == "gate_failed") "coverage" else rawKind
        // A run past --max-states is an error with cause "budget", exit 20.
        val budget = kind == "error" && outObj.stringOrNull("cause") == "budget"
        val expectedExit = (if (budget) EXIT_BUDGET else exitForKind[kind])
            ?: throw SpockProtocolException("unknown outcome kind \"$kind\"", exitCode, errText)
        if (exitCode != expectedExit) {
            throw SpockProtocolException(
                "exit $exitCode disagrees with outcome \"$kind\" (expected $expectedExit)",
                exitCode,
                errText,
            )
        }
        val model = root.stringOrNull("model")
        if (!expectedModel.isNullOrEmpty() && kind != "error" && model != expectedModel) {
            throw SpockProtocolException(
                "report model \"$model\" disagrees with requested \"$expectedModel\"",
                exitCode,
                errText,
            )
        }

        val outcome = TraceOutcome(
            kind = kind,
            line = outObj.intOrNull("line"),
            name = outObj.stringOrNull("name"),
            errors = outObj.stringList("errors"),
            misses = parseMisses(outObj),
            message = outObj.stringOrNull("message"),
            location = parseLocation(outObj.objOrNull("location")),
        )

        val behavior = parseBehavior(root)
        val coverage = root.objOrNull("coverage")?.let { cov ->
            CoverageSummary(
                actions = cov.stringList("actions"),
                leafActions = cov.stringList("leaf_actions"),
                missingActions = cov.stringList("missing_actions"),
                observedFields = cov.stringList("observed_fields"),
                specFields = cov.stringList("spec_fields"),
                missingFields = cov.stringList("missing_fields"),
                stutters = cov.intOrNull("stutters") ?: 0,
            )
        }

        return TraceReport(
            version = version,
            spec = root.stringOrNull("spec") ?: "",
            model = model,
            tracePath = root.stringOrNull("trace") ?: "",
            outcome = outcome,
            states = root.intOrNull("states") ?: 0,
            matched = root.intOrNull("matched") ?: 0,
            most = root.intOrNull("most") ?: 0,
            generated = root.longOrNull("generated") ?: 0L,
            seconds = root.doubleOrNull("seconds") ?: 0.0,
            behavior = behavior,
            coverage = coverage,
            exitCode = exitCode,
        )
    }

    private fun parseBehavior(root: JsonObject): List<MatchedStep> {
        val arr = root.get("behavior")?.takeIf { it.isJsonArray }?.asJsonArray ?: return emptyList()
        return arr.mapNotNull { el ->
            val obj = el.takeIf { it.isJsonObject }?.asJsonObject ?: return@mapNotNull null
            MatchedStep(
                line = obj.intOrNull("line"),
                action = obj.stringOrNull("action"),
                argsJson = obj.get("args")?.toCompactJson() ?: "[]",
                stateJson = obj.get("state")?.toCompactJson() ?: "{}",
            )
        }
    }

    private fun parseMisses(outObj: JsonObject): List<TraceMiss> {
        val arr = outObj.get("misses")?.takeIf { it.isJsonArray }?.asJsonArray ?: return emptyList()
        return arr.mapNotNull { el ->
            val obj = el.takeIf { it.isJsonObject }?.asJsonObject ?: return@mapNotNull null
            val whyObj = obj.objOrNull("why") ?: return@mapNotNull null
            val whyKind = whyObj.stringOrNull("kind") ?: return@mapNotNull null
            val diffs = whyObj.get("differences")?.takeIf { it.isJsonArray }?.asJsonArray?.mapNotNull { dEl ->
                val dObj = dEl.takeIf { it.isJsonObject }?.asJsonObject ?: return@mapNotNull null
                StateDifference(
                    path = dObj.stringOrNull("path") ?: "?",
                    seenJson = dObj.get("seen")?.toCompactJson() ?: "null",
                    specJson = dObj.get("spec")?.toCompactJson() ?: "null",
                )
            } ?: emptyList()

            TraceMiss(
                from = parseStep(obj.objOrNull("from")),
                why = MissWhy(
                    kind = whyKind,
                    argumentsJson = whyObj.get("arguments")?.toCompactJson(),
                    step = parseStep(whyObj.objOrNull("step")),
                    differences = diffs,
                ),
            )
        }
    }

    private fun parseStep(obj: JsonObject?): SpockStep? {
        if (obj == null) return null
        return SpockStep(
            action = obj.stringOrNull("action"),
            argsJson = obj.get("args")?.toCompactJson() ?: "[]",
            stateJson = obj.get("state")?.toCompactJson() ?: "{}",
        )
    }

    private fun parseLocation(obj: JsonObject?): SpockLocation? {
        if (obj == null) return null
        return SpockLocation(
            file = obj.stringOrNull("file") ?: "",
            line = obj.intOrNull("line") ?: 0,
            column = obj.intOrNull("column") ?: 0,
        )
    }

    private fun JsonObject.objOrNull(key: String): JsonObject? =
        get(key)?.takeIf { it.isJsonObject }?.asJsonObject

    private fun JsonObject.stringOrNull(key: String): String? =
        get(key)?.takeIf { it.isJsonPrimitive && it.asJsonPrimitive.isString }?.asString

    private fun JsonObject.intOrNull(key: String): Int? =
        get(key)?.takeIf { it.isJsonPrimitive && it.asJsonPrimitive.isNumber }?.asInt

    private fun JsonObject.longOrNull(key: String): Long? =
        get(key)?.takeIf { it.isJsonPrimitive && it.asJsonPrimitive.isNumber }?.asLong

    private fun JsonObject.doubleOrNull(key: String): Double? =
        get(key)?.takeIf { it.isJsonPrimitive && it.asJsonPrimitive.isNumber }?.asDouble

    private fun JsonObject.stringList(key: String): List<String> {
        val arr = get(key)?.takeIf { it.isJsonArray }?.asJsonArray ?: return emptyList()
        return arr.mapNotNull { el -> el.takeIf { it.isJsonPrimitive && it.asJsonPrimitive.isString }?.asString }
    }

    private fun JsonElement.toCompactJson(): String = JsonSanitizer.gson.toJson(this)
}
