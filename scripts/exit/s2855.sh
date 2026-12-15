#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Keep the system pasteboard exercise in a hosted, main-actor unit test.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
ios=clients/swift/ios
f=$ios/MasonIOSTests/IOSOnlyTests.swift
host=$(sed -n '/^  MasonIOSTestHost:/,/^  MasonIOSTests:/p' "$ios/project.yml")
grep -q 'type: application' <<<"$host"
grep -q 'SUPPORTED_PLATFORMS: iphonesimulator' <<<"$host"
tests=$(sed -n '/^  MasonIOSTests:/,/^schemes:/p' "$ios/project.yml")
grep -q 'target: MasonIOSTestHost' <<<"$tests"
grep -Fq 'TEST_HOST: $(BUILT_PRODUCTS_DIR)/MasonIOSTestHost.app/MasonIOSTestHost' <<<"$tests"
grep -Fq 'BUNDLE_LOADER: $(TEST_HOST)' <<<"$tests"
grep -B1 '^final class IOSOnlyTests:' "$f" | grep -q '^@MainActor$'
body=$(sed -n '/^    func testPasteboardCopierWritesTheSystemPasteboard()/,/^    }/p' "$f")
grep -Fq 'XCTAssertTrue(CommandPasteboard.copy("mason pair --now"))' <<<"$body"
grep -Fq 'XCTAssertGreaterThan(UIPasteboard.general.changeCount, before)' <<<"$body"
grep -Fq 'XCTAssertTrue(UIPasteboard.general.hasStrings)' <<<"$body"
if grep -Eq 'DispatchQueue|CopyResult|expectation\(|Task[ .{]' <<<"$body"; then
    echo "pasteboard copy must run synchronously on the main actor" >&2
    exit 1
fi
echo "s2855 ok"
