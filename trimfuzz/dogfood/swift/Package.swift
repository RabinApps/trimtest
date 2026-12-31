// swift-tools-version:5.9
import PackageDescription
let package = Package(name: "A", targets: [.target(name: "A"), .testTarget(name: "ATests", dependencies: ["A"])])
