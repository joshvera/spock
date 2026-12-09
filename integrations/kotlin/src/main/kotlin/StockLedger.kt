package example

data class StockSnapshot(val free: Int, val held: Int)

enum class Cancellation { RETURN_UNIT, DROP_CREDIT }

class StockLedger(private val cancellation: Cancellation = Cancellation.RETURN_UNIT) {
    private var free = 2
    private var held = 0

    fun reserve() {
        check(free > 0) { "No free stock" }
        free--
        held++
    }

    fun cancel() {
        check(held > 0) { "No reservation to cancel" }
        held--
        // DROP_CREDIT injects the implementation defect, not a different model.
        if (cancellation == Cancellation.RETURN_UNIT) free++
    }

    fun snapshot() = StockSnapshot(free = free, held = held)
}
