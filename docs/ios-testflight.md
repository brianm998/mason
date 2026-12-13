# iOS on TestFlight

`.github/workflows/ios-testflight.yml` archives the universal iOS app (`clients/swift/ios`) and
uploads it to TestFlight once per MASON build: a pushed tag `vX.Y.Z-B` (MASON's build tag) or a manual run
(Actions, "iOS TestFlight", Run workflow, with `version`, `build` and `dry_run`). Pushes to the main branch upload nothing.

- `CFBundleShortVersionString` is the version in the tag (checked against `Cargo.toml`); `CFBundleVersion` is MASON's build number, never the run number.
- A real run fails at its first step naming each missing input below; there is no unsigned fallback.
- `dry_run` (the default for a manual run) archives and exports, uploads nothing. Without the inputs it builds unsigned for the simulator.
- Nothing is submitted for review or released on App Store Connect.
- The API key is written to `$RUNNER_TEMP` with mode 0600, never echoed, and deleted in a final `always()` step.

## One-time steps for the owner

1. **Bundle id.** In the Apple Developer portal, Identifiers, register an App ID for the bundle id with the
   **Push Notifications** capability. This project's bundle id is `com.brianm998.mason.ios` (the default in
   `clients/swift/ios/project.yml` and the value of the `IOS_BUNDLE_ID` variable). A fork must register and set its own.
   The APNs `[apns] topic` in `notify.toml` must be the same bundle id.
2. **App record.** In App Store Connect, Apps, New App: iOS, that bundle id, any name and SKU.
3. **API key.** App Store Connect, Users and Access, Integrations, App Store Connect API: create a key with the
   **App Manager** role. Note the Key ID and Issuer ID and download the `.p8` (it can be downloaded once).
4. **Secrets and variable.** In the repository settings add secrets `ASC_KEY_ID`, `ASC_ISSUER_ID`,
   `ASC_KEY_P8` (the whole text of the `.p8` file), `APPLE_TEAM_ID` (the 10-character team id), and the
   repository **variable** `IOS_BUNDLE_ID`.
   The archive and export are signed manually (the API key has no Admin role, so cloud signing cannot work), so
   also add `IOS_DIST_CERT_P12_BASE64` (the Apple Distribution certificate and its private key exported as a
   `.p12`, base64), `IOS_DIST_CERT_PASSWORD` (the `.p12` password) and `IOS_PROVISION_PROFILE_BASE64` (base64 of
   an "App Store Connect" distribution provisioning profile for the bundle id, made with that certificate and
   including Push Notifications). The API key is used only for the upload.
5. **Testers.** In App Store Connect, the app's TestFlight tab: add an internal testing group and its testers
   (they must be users of the team). Internal builds need no review.

Then run the workflow once by hand as a dry run, then once with `dry_run` off. The first real upload has not happened until these are added.
