# SPDX-License-Identifier: GPL-3.0-or-later
#
# The SwiftUI monitor, always built with the release configuration.
#
#   make build   compile every product (-c release)
#   make run     build and start the macOS monitor window
#   make ios     generate the Xcode project (XcodeGen) and build the iOS app for the simulator
#   make clean   remove the build products
#   make version the commit `make run` reports (dev with local changes)
#
# Pass arguments to the monitor with ARGS, e.g. `make run ARGS="--help"`.

SWIFT   ?= swift
CONFIG  := release
PRODUCT ?= MasonMonitor
ARGS    ?=

# The commit this monitor is, so it can tell when a newer one is on the update channel:
# the last commit that changed it, by the same rule as scripts/bundle-monitor.sh. A
# checkout with uncommitted changes to these paths stays a development build ("dev"),
# which never asks to update. Override with `make run BUILD_SHA=...`.
VERSION_PATHS := clients/swift scripts/bundle-monitor.sh
REPO          := $(shell git rev-parse --show-toplevel 2>/dev/null)
BUILD_SHA     ?= $(if $(REPO),$(shell cd "$(REPO)" && git diff --quiet HEAD -- $(VERSION_PATHS) && git rev-list -1 HEAD -- $(VERSION_PATHS)))

.PHONY: build run clean version ios ios-release ios-test macos-store

# The universal iOS app: XcodeGen makes ios/MasonIOS.xcodeproj from ios/project.yml, then
# the project is built unsigned for the simulator. Extra build settings (the bundle id and
# team) go in IOS_SETTINGS, e.g. make ios IOS_SETTINGS="MASON_IOS_BUNDLE_ID=com.example.mason".
IOS_SETTINGS ?=
MAC_SETTINGS ?=
# Both configurations of the generated project must name their entitlements file; without one the
# app is signed with no push entitlement and iOS never gives it a push token.
IOS_CHECK_ENTITLEMENTS = for c in Debug Release; do \
	  grep -q "CODE_SIGN_ENTITLEMENTS = .*MasonIOS-$$c.entitlements" ios/MasonIOS.xcodeproj/project.pbxproj \
	    || { echo "ios/project.yml: the generated project does not use MasonIOS-$$c.entitlements" >&2; exit 1; }; done
ios:
	@command -v xcodegen >/dev/null 2>&1 || { echo "make ios: XcodeGen is not installed; run: brew install xcodegen" >&2; exit 1; }
	@command -v xcodebuild >/dev/null 2>&1 || { echo "make ios: xcodebuild not found; install Xcode" >&2; exit 1; }
	cd ios && xcodegen generate --spec project.yml
	@$(IOS_CHECK_ENTITLEMENTS)
	xcodebuild build -project ios/MasonIOS.xcodeproj -scheme MasonIOS \
	  -destination 'generic/platform=iOS Simulator' -derivedDataPath ios/build \
	  CODE_SIGNING_ALLOWED=NO $(IOS_SETTINGS)

# The same app as a Release build (what the TestFlight archive compiles), unsigned, for generic iOS.
ios-release:
	@command -v xcodegen >/dev/null 2>&1 || { echo "make ios-release: XcodeGen is not installed; run: brew install xcodegen" >&2; exit 1; }
	cd ios && xcodegen generate --spec project.yml
	@$(IOS_CHECK_ENTITLEMENTS)
	xcodebuild build -project ios/MasonIOS.xcodeproj -scheme MasonIOS -configuration Release \
	  -destination 'generic/platform=iOS' -derivedDataPath ios/build-release \
	  CODE_SIGNING_ALLOWED=NO $(IOS_SETTINGS)

# The iOS unit tests (MasonIOSTests) on an iOS Simulator, in CI (ios.yml) or with MASON_IOS_TEST set
# (scripts/ios-nightly.sh, on a Mac with a current Xcode). Refused otherwise: on a Mac whose Xcode
# has the expired test certificate (26.3 and older) the Xcode test action hangs.
# The first available iPhone simulator, by UDID (the runner image's device names change).
# No parentheses in the pattern: make counts them inside $(shell ...), and `[^(]` left one open.
# The 180 s allowance covers a test that took 61.6 s on the CI simulator (run 51308034214).
IOS_TEST_UDID ?= $(shell xcrun simctl list devices available 2>/dev/null | grep -E '^ +iPhone ' | head -1 | grep -Eo '[0-9A-Fa-f]{8}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{12}')
IOS_TEST_DEST ?= platform=iOS Simulator,id=$(IOS_TEST_UDID)
ios-test:
	@command -v xcodegen >/dev/null 2>&1 || { echo "make ios-test: XcodeGen is not installed; run: brew install xcodegen" >&2; exit 1; }
	@[ -n "$$CI$$MASON_IOS_TEST" ] || { echo "make ios-test: runs in CI or from scripts/ios-nightly.sh only (an Xcode with the expired test certificate hangs it)" >&2; exit 1; }
	@[ -n "$(IOS_TEST_UDID)" ] || { echo "make ios-test: no available iPhone simulator on this runner (xcrun simctl list devices available)" >&2; exit 1; }
	cd ios && xcodegen generate --spec project.yml
	xcodebuild test -project ios/MasonIOS.xcodeproj -scheme MasonIOS \
	  -test-timeouts-enabled YES -default-test-execution-time-allowance 180 \
	  -destination '$(IOS_TEST_DEST)' -derivedDataPath ios/build \
	  CODE_SIGNING_ALLOWED=NO $(IOS_SETTINGS)

# The App Sandbox macOS monitor (TestFlight for macOS): XcodeGen makes macos/MasonMacStore.xcodeproj
# from macos/project.yml, then it is built unsigned. Decision 2534.
macos-store:
	@command -v xcodegen >/dev/null 2>&1 || { echo "make macos-store: XcodeGen is not installed; run: brew install xcodegen" >&2; exit 1; }
	cd macos && xcodegen generate --spec project.yml
	xcodebuild build -project macos/MasonMacStore.xcodeproj -scheme MasonMacStore -configuration Release \
	  -destination 'generic/platform=macOS' -derivedDataPath macos/build \
	  CODE_SIGNING_ALLOWED=NO $(MAC_SETTINGS)

# The commit that last changed the monitor goes into BuildStamp.swift for the build, so the
# binary knows it is out of date; the checked-in file is put back afterwards. A tree with
# uncommitted monitor changes is not stamped and stays "dev".
STAMP := Sources/MonitorCore/BuildStamp.swift
SHA   := $(shell git diff --quiet HEAD -- . ../../scripts/bundle-monitor.sh 2>/dev/null && git rev-list -1 HEAD -- . ../../scripts/bundle-monitor.sh 2>/dev/null)

build:
	@if [ -n "$(SHA)" ]; then \
	  printf '// SPDX-License-Identifier: GPL-3.0-or-later\n\npublic enum BuildStamp {\n    public static let commit = "%s"\n}\n' "$(SHA)" > $(STAMP); \
	fi; \
	$(SWIFT) build -c $(CONFIG); status=$$?; \
	git checkout -- $(STAMP); \
	exit $$status

run: build
	$(if $(BUILD_SHA),MASON_MONITOR_VERSION=$(BUILD_SHA) )$(SWIFT) run -c $(CONFIG) --skip-build $(PRODUCT) $(ARGS)

# What `make run` will report as this monitor's version.
version:
	@echo $(or $(BUILD_SHA),dev)

clean:
	$(SWIFT) package clean
