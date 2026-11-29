// swift-tools-version:5.9
// SPDX-License-Identifier: GPL-3.0-or-later
// A small package for scripts/exit/s1416-real.sh: Swift files that import a C target, so the
// build compiles through both compilers.
import PackageDescription

let package = Package(
    name: "Fix",
    platforms: [.macOS(.v13)],
    products: [.library(name: "Fix", targets: ["Fix"])],
    targets: [
        .target(name: "CFix"),
        .target(name: "Fix", dependencies: ["CFix"]),
    ]
)
