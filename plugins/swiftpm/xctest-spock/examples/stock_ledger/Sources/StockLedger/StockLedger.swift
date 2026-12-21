import Logging

/// Production stock ledger with zero Spock dependency —
/// it only accepts a standard `apple/swift-log` `Logger`.
public struct StockLedger: Sendable {
    public private(set) var free: Int
    public private(set) var held: Int = 0
    private let logger: Logger

    public init(initialFree: Int, logger: Logger = Logger(label: "stock-ledger")) {
        self.free = initialFree
        self.logger = logger
        self.logger.info(
            "init",
            metadata: [
                "free": .stringConvertible(self.free),
                "held": .stringConvertible(self.held),
            ]
        )
    }

    public mutating func reserve() {
        self.free -= 1
        self.held += 1
        self.logger.info(
            "reserve",
            metadata: [
                "free": .stringConvertible(self.free),
                "held": .stringConvertible(self.held),
            ]
        )
    }

    public mutating func cancel() {
        self.free += 1
        self.held -= 1
        self.logger.info(
            "cancel",
            metadata: [
                "free": .stringConvertible(self.free),
                "held": .stringConvertible(self.held),
            ]
        )
    }

    /// Intentionally drops a unit (forgets to credit `free`).
    public mutating func cancelBuggy() {
        self.held -= 1
        self.logger.info(
            "cancel",
            metadata: [
                "free": .stringConvertible(self.free),
                "held": .stringConvertible(self.held),
            ]
        )
    }
}
