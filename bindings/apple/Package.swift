// swift-tools-version: 6.0
import PackageDescription

let package = Package(
    name: "Translations",
    platforms: [.macOS(.v13), .iOS(.v16)],
    products: [.library(name: "Translations", targets: ["Translations"])],
    targets: [
        .binaryTarget(name: "CTranslations", path: "CTranslations.xcframework"),
        .target(name: "Translations", dependencies: ["CTranslations"]),
        .executableTarget(name: "MacCheck", dependencies: ["Translations"], path: "Examples/MacCheck"),
    ]
)
