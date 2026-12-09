// swift-tools-version: 6.0
import PackageDescription

// Local XCTest package. Not a published product and not registered in a package index.
let package = Package(
    name: "StockLedger",
    platforms: [.macOS(.v13)],
    targets: [
        .target(name: "StockLedger"),
        .testTarget(
            name: "StockLedgerTests",
            dependencies: ["StockLedger"]
        ),
    ]
)
