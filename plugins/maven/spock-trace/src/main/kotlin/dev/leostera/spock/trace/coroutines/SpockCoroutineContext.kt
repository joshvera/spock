package dev.leostera.spock.trace.coroutines

import dev.leostera.spock.trace.SpockRecorder
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.ThreadContextElement
import kotlinx.coroutines.withContext
import kotlin.coroutines.AbstractCoroutineContextElement
import kotlin.coroutines.CoroutineContext
import kotlin.coroutines.coroutineContext

/**
 * Thread-local holder synchronized across coroutine suspension and dispatcher
 * hops by [SpockRecorderElement].
 */
object SpockRecorderContext {
    private val local = ThreadLocal<SpockRecorder?>()

    /** Returns the [SpockRecorder] active on the current thread/coroutine, or `null`. */
    @JvmStatic
    fun current(): SpockRecorder? = local.get()

    internal fun swap(next: SpockRecorder?): SpockRecorder? {
        val prev = local.get()
        if (next == null) {
            local.remove()
        } else {
            local.set(next)
        }
        return prev
    }

    internal fun restore(prev: SpockRecorder?) {
        if (prev == null) {
            local.remove()
        } else {
            local.set(prev)
        }
    }
}

/**
 * Kotlin Coroutine [ThreadContextElement] that propagates a [SpockRecorder]
 * across suspension points, structured concurrency children (`launch`/`async`),
 * and dispatcher thread hops (`Dispatchers.Default`, `Dispatchers.IO`, etc.).
 *
 * Parallel tests running concurrently each carry their own isolated recorder.
 */
class SpockRecorderElement(
    val recorder: SpockRecorder,
) : AbstractCoroutineContextElement(Key), ThreadContextElement<SpockRecorder?> {

    companion object Key : CoroutineContext.Key<SpockRecorderElement>

    override fun updateThreadContext(context: CoroutineContext): SpockRecorder? =
        SpockRecorderContext.swap(recorder)

    override fun restoreThreadContext(context: CoroutineContext, oldState: SpockRecorder?) {
        SpockRecorderContext.restore(oldState)
    }
}

/** Returns a [SpockRecorderElement] for use with `withContext` or `launch`. */
fun SpockRecorder.asCoroutineElement(): SpockRecorderElement = SpockRecorderElement(this)

/** Runs [block] with [recorder] active in both coroutine context and [SpockRecorderContext.current]. */
suspend fun <T> withSpockRecorder(
    recorder: SpockRecorder,
    block: suspend CoroutineScope.() -> T,
): T = withContext(SpockRecorderElement(recorder), block)

/** Returns the active [SpockRecorder] from the current `coroutineContext`, or `null`. */
suspend fun currentSpockRecorder(): SpockRecorder? =
    coroutineContext[SpockRecorderElement]?.recorder ?: SpockRecorderContext.current()
