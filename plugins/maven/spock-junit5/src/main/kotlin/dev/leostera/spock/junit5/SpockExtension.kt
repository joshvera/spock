package dev.leostera.spock.junit5

import dev.leostera.spock.trace.CoverageRequirement
import dev.leostera.spock.trace.CoverageTracker
import dev.leostera.spock.trace.SpockOptions
import dev.leostera.spock.trace.SpockRecorder
import dev.leostera.spock.trace.Trace
import org.junit.jupiter.api.extension.AfterAllCallback
import org.junit.jupiter.api.extension.AfterEachCallback
import org.junit.jupiter.api.extension.BeforeEachCallback
import org.junit.jupiter.api.extension.ExtensionContext
import org.junit.jupiter.api.extension.ParameterContext
import org.junit.jupiter.api.extension.ParameterResolver
import org.junit.jupiter.api.extension.TestExecutionExceptionHandler
import org.slf4j.Logger
import java.nio.file.Path
import java.time.Duration

/**
 * Thin JUnit 5 Extension adapter backed by `dev.leostera.spock:spock-trace`.
 *
 * Usable in two ways:
 * 1. Declaratively via `@SpockSpec("spec/stock_ledger.spock", model = "conserved")` on a test method or class.
 * 2. Programmatically via `@RegisterExtension`:
 *    ```kotlin
 *    @RegisterExtension
 *    val spock = SpockExtension(
 *        spec = "spec/stock_ledger.spock",
 *        model = "conserved",
 *        init = mapOf("free" to 2, "held" to 0),
 *    )
 *    ```
 *
 * Safe for parallel JUnit 5 test execution (`@Execution(ExecutionMode.CONCURRENT)`):
 * each test invocation gets its own isolated [SpockRecorder] in JUnit's [ExtensionContext.Store].
 * If the test body throws, trace verification is skipped so regular JUnit failures are never masked.
 */
class SpockExtension private constructor(
    private val defaultSpec: Path?,
    private val defaultOptions: SpockOptions?,
    private val suiteTracker: CoverageTracker?,
    private val suiteRequirement: CoverageRequirement?,
) : BeforeEachCallback, AfterEachCallback, TestExecutionExceptionHandler, ParameterResolver, AfterAllCallback {

    /** No-arg constructor invoked by `@ExtendWith(SpockExtension::class)` / `@SpockSpec`. */
    constructor() : this(null, null, null, null)

    /** Programmatic per-test or per-class extension configuration. */
    @JvmOverloads
    constructor(
        spec: Path,
        options: SpockOptions = SpockOptions(),
    ) : this(spec, options, options.coverage, null)

    @JvmOverloads
    constructor(
        spec: String,
        model: String? = null,
        partial: Boolean = false,
        fields: Boolean = true,
        init: Any? = null,
        coverage: CoverageTracker? = null,
    ) : this(
        defaultSpec = Path.of(spec),
        defaultOptions = SpockOptions(
            model = model,
            partial = partial,
            fields = fields,
            init = init,
            coverage = coverage,
        ),
        suiteTracker = coverage,
        suiteRequirement = null,
    )

    companion object {
        private val NAMESPACE = ExtensionContext.Namespace.create(SpockExtension::class.java)
        private const val KEY_RECORDER = "recorder"
        private const val KEY_FAILED = "failed"

        /**
         * Creates a class-level extension that shares a [CoverageTracker] across tests
         * and asserts [requirement] in `afterAll`.
         */
        @JvmStatic
        @JvmOverloads
        fun suite(
            spec: String,
            model: String? = null,
            partial: Boolean = true,
            fields: Boolean = true,
            init: Any? = null,
            requirement: CoverageRequirement = CoverageRequirement(
                requireAllActions = true,
                requireAllFields = true,
                maxStutters = 0,
            ),
        ): SpockExtension {
            val tracker = CoverageTracker()
            return SpockExtension(
                defaultSpec = Path.of(spec),
                defaultOptions = SpockOptions(
                    model = model,
                    partial = partial,
                    fields = fields,
                    init = init,
                    coverage = tracker,
                ),
                suiteTracker = tracker,
                suiteRequirement = requirement,
            )
        }
    }

    override fun beforeEach(context: ExtensionContext) {
        val resolved = resolveSpecAndOptions(context) ?: return
        val recorder = SpockRecorder(resolved.first, resolved.second)
        val store = context.getStore(NAMESPACE)
        store.put(KEY_RECORDER, recorder)
        store.put(KEY_FAILED, false)
    }

    override fun handleTestExecutionException(context: ExtensionContext, throwable: Throwable) {
        val store = context.getStore(NAMESPACE)
        store.put(KEY_FAILED, true)
        store.get(KEY_RECORDER, SpockRecorder::class.java)?.abort()
        throw throwable
    }

    override fun afterEach(context: ExtensionContext) {
        val store = context.getStore(NAMESPACE)
        val recorder = store.remove(KEY_RECORDER, SpockRecorder::class.java) ?: return
        val failed = store.remove(KEY_FAILED, Boolean::class.javaObjectType) == true
        if (failed || context.executionException.isPresent) {
            recorder.abort()
            return
        }
        if (!recorder.isClosed) {
            recorder.verify()
        }
    }

    override fun afterAll(context: ExtensionContext) {
        val tracker = suiteTracker ?: return
        val req = suiteRequirement ?: return
        tracker.assertCoverage(req)
    }

    override fun supportsParameter(parameterContext: ParameterContext, extensionContext: ExtensionContext): Boolean {
        val type = parameterContext.parameter.type
        if (type != SpockRecorder::class.java && type != Trace::class.java && type != Logger::class.java) {
            return false
        }
        return extensionContext.getStore(NAMESPACE).get(KEY_RECORDER, SpockRecorder::class.java) != null ||
            resolveSpecAndOptions(extensionContext) != null
    }

    override fun resolveParameter(parameterContext: ParameterContext, extensionContext: ExtensionContext): Any {
        val store = extensionContext.getStore(NAMESPACE)
        val recorder = store.get(KEY_RECORDER, SpockRecorder::class.java)
            ?: throw IllegalStateException("SpockExtension has no active SpockRecorder for ${extensionContext.displayName}")
        return when (parameterContext.parameter.type) {
            SpockRecorder::class.java -> recorder
            Trace::class.java -> recorder.trace
            Logger::class.java -> recorder.logger(extensionContext.displayName)
            else -> throw IllegalArgumentException("Unsupported SpockExtension parameter type: ${parameterContext.parameter.type}")
        }
    }

    private fun resolveSpecAndOptions(context: ExtensionContext): Pair<Path, SpockOptions>? {
        val methodAnn = context.testMethod.map { it.getAnnotation(SpockSpec::class.java) }.orElse(null)
        val classAnn = context.testClass.map { it.getAnnotation(SpockSpec::class.java) }.orElse(null)
        val ann = methodAnn ?: classAnn

        if (ann != null) {
            val specPath = Path.of(ann.spec)
            val opts = SpockOptions(
                model = ann.model.takeIf { it.isNotEmpty() },
                root = ann.root.takeIf { it.isNotEmpty() }?.let(Path::of),
                maxStates = ann.maxStates.takeIf { it > 0 },
                timeout = Duration.ofSeconds(ann.timeoutSeconds.coerceAtLeast(1)),
                partial = ann.partial,
                fields = ann.fields,
                requireActions = ann.requireActions.toList(),
                requireFields = ann.requireFields.toList(),
                maxStutters = ann.maxStutters.takeIf { it >= 0 },
                init = defaultOptions?.init,
                coverage = suiteTracker ?: defaultOptions?.coverage,
            )
            return specPath to opts
        }

        val spec = defaultSpec ?: return null
        val opts = defaultOptions ?: SpockOptions()
        return spec to opts
    }
}
