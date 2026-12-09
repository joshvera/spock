/// A warehouse that reserves free units and cancels held ones.
///
/// Post-states are whatever these fields hold after the call. A dropped credit
/// is a real omission in `cancel`, not a trace the caller invents.
struct Warehouse {
    enum CancelCredit: Equatable {
        case returned
        case dropped
    }

    enum Failure: Error, Equatable {
        case noFreeUnit
        case noHeldUnit
    }

    let capacity: Int
    private var freeUnits: Int
    private var heldUnits: Int
    private var cancelCredit: CancelCredit

    init(capacity: Int, cancelCredit: CancelCredit = .returned) {
        precondition(capacity >= 0, "capacity is a stock count")
        self.capacity = capacity
        self.freeUnits = capacity
        self.heldUnits = 0
        self.cancelCredit = cancelCredit
    }

    func observed() -> LedgerState {
        LedgerState(free: freeUnits, held: heldUnits)
    }

    mutating func reserve() throws {
        guard freeUnits > 0 else { throw Failure.noFreeUnit }
        freeUnits -= 1
        heldUnits += 1
    }

    mutating func cancel() throws {
        guard heldUnits > 0 else { throw Failure.noHeldUnit }
        heldUnits -= 1
        if cancelCredit == .returned {
            freeUnits += 1
        }
    }

    mutating func injectDroppedCredit() {
        cancelCredit = .dropped
    }

    mutating func repairCancellation() {
        cancelCredit = .returned
    }
}

struct LedgerState: Equatable, Encodable {
    var free: Int
    var held: Int
}

enum LedgerAction: String {
    case reserve
    case cancel
}
