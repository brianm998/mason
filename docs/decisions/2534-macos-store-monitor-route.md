<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2534: the macOS monitor on TestFlight, App Sandbox, route (c)

Status: accepted (route chosen by the stage; the bundle id and App Store Connect setup are the owner's)

## Decision

A second build of the macOS monitor, `MasonMacStore`, is archived with the App Sandbox and
uploaded to TestFlight for macOS once per MASON build, beside the iOS upload. The Developer ID
notarized `MASON-<ver>-macos.dmg` and its job (`macos-package`, `scripts/package/**`) are
unchanged. The daemon and CLI stay in the `.pkg`: the store cannot install them. Nothing goes to
App Review.

## How the sandboxed monitor reaches the daemon: route (c)

A sandboxed app's home is its container, so it cannot read `~/Library/Application Support/mason`.

- (a) Pair over LAN like iOS: rejected. It needs `[lan] enabled` on the daemon, and docs/ios.md
  describes no loopback pairing, so it would make the Mac monitor depend on a setting that is off
  by default.
- (b) masond writes `daemon.json` and the secret into an app-group container: rejected. It changes
  `crates/daemon`, writes the owner secret into a second place, and needs a team-prefixed group id.
- (c) A folder the owner picks once, kept as an app-scoped security bookmark: chosen. No daemon
  change, no new secret copy. On first launch the app shows an open panel for
  `~/Library/Application Support/mason`; `File > Choose MASON Data Folder…` repeats it.
  `StoreDiscovery` resolves the bookmark and reads `daemon.json` and `owner.secret` through the
  existing `Discovery.info(file:)`, holding access only while reading.

## Entitlements (clients/swift/macos/MasonMacStore/MasonMacStore.entitlements)

- `com.apple.security.app-sandbox`: required for the Mac App Store and TestFlight.
- `com.apple.security.network.client`: the monitor connects out to masond on loopback.
- `com.apple.security.files.user-selected.read-only`: the data folder the owner picks; read only,
  the monitor never writes there.
- `com.apple.security.files.bookmarks.app-scope`: keeps that choice across launches.

No other key is allowed; the exit script s2759 compares the file with this list.

## Store flavour

`-DMASON_APP_STORE` (set by `project.yml`) compiles out in-app monitor update (`install`,
`relaunchInPlace`, `replace`, `onInstall`), the `mason://` claim and the Terminal launcher. The
model's `flavour = .store` makes Open session copy the `mason task open N` line, and
`updateAvailable` false. The dmg build is unchanged.

## Bundle id

A separate macOS app record, `com.brianm998.mason.macos` (default in `project.yml`, overridden by
the `MAC_BUNDLE_ID` repository variable). Adding the macOS platform to the iOS record for universal
purchase is also possible: set `MAC_BUNDLE_ID` to the iOS id. The owner chooses.

## Not verified

No archive, export or upload was run (needs the owner's certificates and profile); the sandbox's
loopback connection and the bookmark round trip were not run on a real sandboxed app; the
dry-run dispatch was not made. The app has no icon asset yet (the code sets the mascot at launch).
