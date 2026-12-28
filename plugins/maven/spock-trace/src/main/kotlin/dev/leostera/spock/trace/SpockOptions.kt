package dev.leostera.spock.trace

import java.nio.file.Path
import java.time.Duration

/**
 * Configuration for `spock trace` checks and [SpockRecorder].
 *
 * When used via [SpockRecorder], [spockTrace], [SpockTrace.assertConforms], or `@SpockSpec`,
 * strict coverage defaults are enforced automatically:
 * `requireAllActions = true`, `requireAllFields = true`, `maxStutters = 0`.
 *
 * Opt out cleanly with:
 * - `partial = true` — relaxes all strict defaults for intentional partial-scenario tests
 * - `fields = false` — action-only mode (emits `{}` states and disables `requireAllFields`)
 * - `init = state` — pre-seeds initial state for systems that only emit transition events
 */
data class SpockOptions @JvmOverloads constructor(
    val model: String? = null,
    val root: Path? = null,
    val spockBin: Path? = null,
    val maxStates: Int? = null,
    val timeout: Duration = Duration.ofSeconds(30),
    val partial: Boolean = false,
    val fields: Boolean = true,
    val requireAllActions: Boolean? = null,
    val requireActions: List<String> = emptyList(),
    val requireAllFields: Boolean? = null,
    val requireFields: List<String> = emptyList(),
    val maxStutters: Int? = null,
    val init: Any? = null,
    val coverage: CoverageTracker? = null,
) {
    /**
     * Applies strict coverage defaults (`requireAllActions = true`,
     * `requireAllFields = true` unless `fields = false`, `maxStutters = 0`)
     * unless `partial = true` or explicit overrides were supplied.
     */
    fun withStrictDefaults(): SpockOptions {
        val effectiveRequireAllFields = when {
            !fields -> false
            requireAllFields != null -> requireAllFields
            !partial -> true
            else -> false
        }
        val effectiveRequireAllActions = when {
            requireAllActions != null -> requireAllActions
            !partial -> true
            else -> false
        }
        val effectiveMaxStutters = when {
            maxStutters != null -> maxStutters
            !partial -> 0
            else -> null
        }
        return copy(
            requireAllActions = effectiveRequireAllActions,
            requireAllFields = effectiveRequireAllFields,
            maxStutters = effectiveMaxStutters,
        )
    }
}

/** Aggregate coverage gates across one or more traces in a test suite. */
data class CoverageRequirement @JvmOverloads constructor(
    val requireAllActions: Boolean = false,
    val requireActions: List<String> = emptyList(),
    val requireAllFields: Boolean = false,
    val requireFields: List<String> = emptyList(),
    val maxStutters: Int? = null,
)

/** Result of evaluating a [CoverageRequirement] against a [CoverageTracker]. */
data class CoverageResult(
    val ok: Boolean,
    val missingActions: List<String>,
    val missingFields: List<String>,
    val stutters: Int,
    val message: String,
)

/** Thread-safe suite-level coverage tracker across parallel tests. */
class CoverageTracker {
    private val lock = Any()
    private var traces = 0
    private var lines = 0
    private var stutters = 0
    private val actions = linkedSetOf<String>()
    private val leafActions = linkedSetOf<String>()
    private val fields = linkedSetOf<String>()
    private val specFields = linkedSetOf<String>()

    fun record(report: TraceReport) {
        synchronized(lock) {
            traces += 1
            lines += report.states
            val cov = report.coverage ?: return
            stutters += cov.stutters
            actions.addAll(cov.actions)
            leafActions.addAll(cov.leafActions)
            fields.addAll(cov.observedFields)
            specFields.addAll(cov.specFields)
        }
    }

    fun check(req: CoverageRequirement): CoverageResult {
        val curActions: Set<String>
        val curLeafActions: Set<String>
        val curFields: Set<String>
        val curSpecFields: Set<String>
        val curStutters: Int
        synchronized(lock) {
            curActions = actions.toSet()
            curLeafActions = leafActions.toSet()
            curFields = fields.toSet()
            curSpecFields = specFields.toSet()
            curStutters = stutters
        }

        val missingActions = sortedSetOf<String>()
        if (req.requireAllActions) {
            missingActions.addAll(curLeafActions - curActions)
        }
        for (wanted in req.requireActions) {
            val suffix = "::$wanted"
            if (wanted !in curActions && curActions.none { it.endsWith(suffix) }) {
                missingActions.add(wanted)
            }
        }

        val missingFields = sortedSetOf<String>()
        if (req.requireAllFields) {
            missingFields.addAll(curSpecFields - curFields)
        }
        for (wanted in req.requireFields) {
            if (wanted in curFields) continue
            val prefix = "$wanted."
            val leaves = curSpecFields.filter { it.startsWith(prefix) }
            if (leaves.isEmpty() || !leaves.all { it in curFields }) {
                missingFields.add(wanted)
            }
        }

        val problems = mutableListOf<String>()
        if (missingActions.isNotEmpty()) {
            problems.add("missing actions: ${missingActions.joinToString(", ")}")
        }
        if (missingFields.isNotEmpty()) {
            problems.add("missing fields: ${missingFields.joinToString(", ")}")
        }
        if (req.maxStutters != null && curStutters > req.maxStutters) {
            problems.add("stutters $curStutters exceeded maxStutters ${req.maxStutters}")
        }

        return if (problems.isEmpty()) {
            CoverageResult(
                ok = true,
                missingActions = emptyList(),
                missingFields = emptyList(),
                stutters = curStutters,
                message = "spock coverage ok (${curActions.size}/${curLeafActions.size} actions, ${curFields.size}/${curSpecFields.size} fields, $curStutters stutters)",
            )
        } else {
            CoverageResult(
                ok = false,
                missingActions = missingActions.toList(),
                missingFields = missingFields.toList(),
                stutters = curStutters,
                message = "spock coverage failed: ${problems.joinToString("; ")}",
            )
        }
    }

    fun assertCoverage(req: CoverageRequirement) {
        val result = check(req)
        if (!result.ok) {
            throw SpockConformanceException(result.message, null)
        }
    }

    fun reset() {
        synchronized(lock) {
            traces = 0
            lines = 0
            stutters = 0
            actions.clear()
            leafActions.clear()
            fields.clear()
            specFields.clear()
        }
    }
}
