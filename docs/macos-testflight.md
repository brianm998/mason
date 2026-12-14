<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# macOS TestFlight

The macOS monitor ships two ways: the notarized dmg (unchanged, docs/RELEASING.md) and an App
Sandbox build for TestFlight for macOS, `.github/workflows/macos-testflight.yml`, once per MASON
build (the same build number as the iOS upload). Nothing goes to App Review. The daemon and CLI
stay in the `.pkg`. Design: docs/decisions/2534-macos-store-monitor-route.md.

The sandboxed monitor asks once for the MASON data folder (`~/Library/Application Support/mason`)
and remembers it. It does not update itself and Open session copies the `mason task open N` line.

## Owner's one-time setup

- [ ] In App Store Connect, create a macOS app record (bundle id `com.brianm998.mason.macos`) or add
      the macOS platform to the iOS record (then set the variable below to the iOS id).
- [ ] Create an Apple Distribution and a Mac Installer Distribution certificate; export both from
      Keychain Access as one .p12.
- [ ] Create a Mac App Store Connect provisioning profile for the bundle id.
- [ ] Repository secrets: `MAC_DIST_CERT_P12_BASE64` (`base64 -i certs.p12`), `MAC_DIST_CERT_PASSWORD`,
      `MAC_PROVISION_PROFILE_BASE64`. Already set for the other jobs: `ASC_KEY_P8`, `ASC_KEY_ID`,
      `ASC_ISSUER_ID`, `APPLE_TEAM_ID`.
- [ ] Repository variable `MAC_BUNDLE_ID`.
- [ ] Run the workflow once by hand with `dry_run` true (the default): it archives and exports and
      uploads nothing. Then a tag run uploads.

Until the secrets exist the job warns and builds unsigned; it never fails a release for them.

## Local build

`make -C clients/swift macos-store` (needs XcodeGen) builds the sandbox flavour unsigned.
