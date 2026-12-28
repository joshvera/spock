package dev.leostera.spock.junit5

import org.junit.jupiter.api.extension.ExtendWith

/**
 * Declares a Spock trace conformance specification for a JUnit 5 test method or class.
 *
 * Automatically registers [SpockExtension], injects a per-test [dev.leostera.spock.trace.SpockRecorder]
 * (or [org.slf4j.Logger] / [dev.leostera.spock.trace.Trace]) into the test method, and runs
 * `spock trace` after the test completes with strict coverage defaults
 * (`requireAllActions = true`, `requireAllFields = true`, `maxStutters = 0`).
 *
 * Example:
 * ```kotlin
 * @Test
 * @SpockSpec("spec/stock_ledger.spock", model = "conserved")
 * fun reserveAndCancelConform(spock: SpockRecorder) {
 *     val ledger = StockLedger(2, spock.logger())
 *     ledger.reserve()
 *     ledger.cancel()
 * }
 * ```
 */
@Target(AnnotationTarget.FUNCTION, AnnotationTarget.CLASS)
@Retention(AnnotationRetention.RUNTIME)
@ExtendWith(SpockExtension::class)
annotation class SpockSpec(
    /** Path to the `.spock` specification file. */
    val spec: String,
    /** Named model inside the `.spock` file (`--model`). */
    val model: String = "",
    /** Optional import root directory (`--root`). */
    val root: String = "",
    /** Relax strict coverage defaults for intentional partial-scenario tests. */
    val partial: Boolean = false,
    /** Set `false` for action-only mode (emits `{}` states and disables `requireAllFields`). */
    val fields: Boolean = true,
    /** Override `--max-stutters` (`-1` uses strict default `0`, or unset when `partial = true`). */
    val maxStutters: Int = -1,
    /** Specific actions required in this trace (`--require-actions`). */
    val requireActions: Array<String> = [],
    /** Specific state fields required in this trace (`--require-fields`). */
    val requireFields: Array<String> = [],
    /** Optional `--max-states` bound (`0` leaves default). */
    val maxStates: Int = 0,
    /** Subprocess timeout in seconds (default 30). */
    val timeoutSeconds: Long = 30,
)
