// swift-tools-version: 6.0
import PackageDescription

let package = Package(
    name: "stock-ledger-example",
    platforms: [.macOS(.v13)],
    dependencies: [
        .package(path: "../.."),
        .package(url: "https://github.com/apple/swift-log.git", from: "1.13.0"),
    ],
    targets: [
        .target(
            name: "StockLedger",
            dependencies: [
                .product(name: "Logging", package: "swift-log"),
            ]
        ),
        .testTarget(
            name: "StockLedgerTests",
            dependencies: [
                "StockLedger",
                .product(name: "XCTestSpock", package: "xctest-spock"),
                .product(name: "SpockLogging", package: "xctest-spock"),
            ]
        ),
    ]
)
