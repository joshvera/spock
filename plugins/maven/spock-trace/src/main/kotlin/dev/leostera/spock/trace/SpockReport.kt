package dev.leostera.spock.trace

/** Raised when the spock CLI is missing, times out, or violates the v1 JSON protocol. */
class SpockProtocolException(
    message: String,
    val exitCode: Int? = null,
    val stderr: String = "",
    cause: Throwable? = null,
) : RuntimeException(message, cause)

/** Raised when `spock trace` returns a valid non-matching conformance or coverage verdict. */
class SpockConformanceException(
    message: String,
    val report: TraceReport?,
) : AssertionError(message)

/** Source location attached to a checker error diagnostic. */
data class SpockLocation(
    val file: String,
    val line: Int,
    val column: Int,
)

/** Single state transition inside a miss explanation. */
data class SpockStep(
    val action: String?,
    val argsJson: String = "[]",
    val stateJson: String = "{}",
)

/** Single matched state in the trace behavior returned by `spock trace`. */
data class MatchedStep(
    val line: Int?,
    val action: String?,
    val argsJson: String = "[]",
    val stateJson: String = "{}",
)

/** Field-level mismatch reported when a candidate step differs from an observed state. */
data class StateDifference(
    val path: String,
    val seenJson: String,
    val specJson: String,
)

/** Explanation of why a reachable predecessor state could not match a trace line. */
data class MissWhy(
    val kind: String,
    val argumentsJson: String? = null,
    val step: SpockStep? = null,
    val differences: List<StateDifference> = emptyList(),
)

/** Pairs a reachable predecessor state with why the next observed line failed. */
data class TraceMiss(
    val from: SpockStep?,
    val why: MissWhy,
)

/** Discriminated verdict of a `spock trace --json` report. */
data class TraceOutcome(
    val kind: String,
    val line: Int? = null,
    val name: String? = null,
    val errors: List<String> = emptyList(),
    val misses: List<TraceMiss> = emptyList(),
    val message: String? = null,
    val location: SpockLocation? = null,
)

/** Per-trace coverage reported by `spock trace --json`. */
data class CoverageSummary(
    val actions: List<String>,
    val leafActions: List<String>,
    val missingActions: List<String>,
    val observedFields: List<String>,
    val specFields: List<String>,
    val missingFields: List<String>,
    val stutters: Int,
)

/** Validated v1 JSON report returned by `spock trace --json`. */
data class TraceReport(
    val version: Int,
    val spec: String,
    val model: String?,
    val tracePath: String,
    val outcome: TraceOutcome,
    val states: Int,
    val matched: Int,
    val most: Int,
    val generated: Long,
    val seconds: Double,
    val behavior: List<MatchedStep> = emptyList(),
    val coverage: CoverageSummary? = null,
    val exitCode: Int,
) {
    /** True iff the trace conformed and passed all requested coverage gates. */
    val matches: Boolean
        get() = outcome.kind == "matches" && exitCode == SpockTrace.EXIT_MATCHES

    /**
     * Formats a rich, multi-line diagnostic matching Spock's Go and BEAM plugins
     * (`why:` misses, aligned `trace:` behavior with failure markers, and coverage `hint:`).
     */
    fun summary(): String {
        val label = if (model.isNullOrEmpty()) spec else "$spec (model $model)"
        val failLine = outcome.line ?: 0
        return when (outcome.kind) {
            "matches" -> "trace conforms to $label ($matched/$states states)"
            "diverges" -> buildString {
                append("trace diverges from $label at line $failLine ($matched/$states states matched)")
                if (outcome.misses.isNotEmpty()) {
                    append("\n\n  why:")
                    outcome.misses.take(5).forEach { miss ->
                        when (miss.why.kind) {
                            "differs" -> {
                                val act = miss.why.step?.action ?: "init"
                                val parts = miss.why.differences.joinToString(", ") { d ->
                                    "${d.path}: spec expects ${d.specJson}, observed ${d.seenJson}"
                                }
                                append("\n    $act -> $parts")
                            }
                            "not_enabled" -> {
                                val from = miss.from?.action ?: "init"
                                append("\n    action is not enabled after $from")
                            }
                            "arguments" -> {
                                val args = miss.why.argumentsJson ?: "[]"
                                append("\n    action enabled only with arguments: $args")
                            }
                            else -> {
                                append("\n    ${miss.why.kind}")
                            }
                        }
                    }
                }
                appendBehavior(this, behavior, failLine, "diverges here")
            }
            "invariant" -> buildString {
                append("trace violates invariant ${outcome.name.orEmpty()} in $label at line $failLine ($matched/$states states)")
                appendBehavior(this, behavior, failLine, "invariant violated")
            }
            "step_property" -> buildString {
                append("trace violates step property ${outcome.name.orEmpty()} in $label at line $failLine ($matched/$states states)")
                appendBehavior(this, behavior, failLine, "step property violated")
            }
            "coverage" -> buildString {
                append("trace failed coverage gates for $label ($matched/$states states matched)\n\n  coverage errors:")
                for (err in outcome.errors) {
                    append("\n    - $err")
                }
                append("\n\n  hint: pass partial = true or fields = false if a partial scenario is intentional")
            }
            "error" -> "spock trace error for $label: ${outcome.message.orEmpty()}"
            else -> "spock trace outcome \"${outcome.kind}\" (exit $exitCode)"
        }
    }

    private companion object {
        fun appendBehavior(sb: StringBuilder, steps: List<MatchedStep>, failLine: Int, tag: String) {
            if (steps.isEmpty()) return
            sb.append("\n\n  trace:")
            var hasFail = false
            for (s in steps) {
                val ln = s.line ?: 0
                val act = s.action ?: "init"
                val marker = if (ln == failLine && failLine > 0) {
                    hasFail = true
                    "  <-- $tag"
                } else {
                    ""
                }
                sb.append("\n    ")
                sb.append(String.format("%2d  %-18s %s%s", ln, act, s.stateJson, marker))
            }
            if (failLine > 0 && !hasFail) {
                sb.append("\n    ")
                sb.append(String.format("%2d  x %s", failLine, tag))
            }
        }
    }
}
