// swift-tools-version: 6.0
import PackageDescription

let package = Package(
    name: "xctest-spock",
    platforms: [.macOS(.v13)],
    products: [
        .library(
            name: "SpockTrace",
            targets: ["SpockTrace"]
        ),
        .library(
            name: "XCTestSpock",
            targets: ["XCTestSpock"]
        ),
        .library(
            name: "SpockLogging",
            targets: ["SpockLogging"]
        ),
    ],
    dependencies: [
        .package(url: "https://github.com/apple/swift-log.git", from: "1.13.0"),
    ],
    targets: [
        .target(
            name: "SpockTrace"
        ),
        .target(
            name: "XCTestSpock",
            dependencies: ["SpockTrace"]
        ),
        .target(
            name: "SpockLogging",
            dependencies: [
                "SpockTrace",
                .product(name: "Logging", package: "swift-log"),
            ]
        ),
        .testTarget(
            name: "XCTestSpockTests",
            dependencies: [
                "SpockTrace",
                "XCTestSpock",
                "SpockLogging",
                .product(name: "Logging", package: "swift-log"),
            ]
        ),
    ]
)
