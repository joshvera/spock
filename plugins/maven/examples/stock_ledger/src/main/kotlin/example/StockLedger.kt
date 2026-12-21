package example

import org.slf4j.Logger
import org.slf4j.LoggerFactory

/**
 * Production stock ledger with zero Spock dependency —
 * it only logs structured transitions via standard SLF4J.
 */
class StockLedger(
    initialFree: Int,
    private val log: Logger = LoggerFactory.getLogger(StockLedger::class.java),
) {
    var free: Int = initialFree
        private set
    var held: Int = 0
        private set

    init {
        log.atInfo().addKeyValue("free", free).addKeyValue("held", held).log("init")
    }

    fun reserve() {
        require(free > 0) { "no free stock to reserve" }
        free -= 1
        held += 1
        log.atInfo().addKeyValue("free", free).addKeyValue("held", held).log("reserve")
    }

    fun cancel() {
        require(held > 0) { "no held stock to cancel" }
        free += 1
        held -= 1
        log.atInfo().addKeyValue("free", free).addKeyValue("held", held).log("cancel")
    }

    /** Intentionally buggy cancel that drops a unit instead of returning it to free. */
    fun cancelBuggy() {
        require(held > 0) { "no held stock to cancel" }
        held -= 1
        log.atInfo().addKeyValue("free", free).addKeyValue("held", held).log("cancel")
    }
}
