# iOS on TestFlight

`.github/workflows/ios-testflight.yml` archives the universal iOS app (`clients/swift/ios`) and
uploads it to TestFlight once per MASON build: MASON's build dispatches the workflow after it pushes the tag `vX.Y.Z-B` (there is no push trigger, so a tag starts no run by itself), or a manual run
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

## Export fails

If the job is red at the export step with `error: exportArchive Cloud signing permission error` and
`error: exportArchive No profiles for 'com.brianm998.mason.ios' were found` (exit 70, seen in run 49053136617),
the archive step has already succeeded: it signs with an Apple Development identity. This is not a compile
error. The export needs an Apple Distribution certificate and an App Store profile for the bundle id, and the
App Store Connect API key could not create them. Fix it in the Apple account, not in code: confirm the role of
the key from step 3 can create cloud-managed distribution signing, confirm the team has a distribution
certificate and an App Store profile for the bundle id (the App record from step 2 must exist), then run the
workflow by hand with `dry_run` on and check that the export step passes.

## Archive has no push entitlement

If the step "Check the push entitlement" is red, the archived app has no `aps-environment = production`, so iOS
would never give it a push token. Check that `clients/swift/ios/project.yml` sets `CODE_SIGN_ENTITLEMENTS` under
`settings: configs:` (XcodeGen ignores `configs:` anywhere else). If the archive step itself fails because the
profile does not include `aps-environment`, turn on Push Notifications for the App ID, make the App Store profile
again and update `IOS_PROVISION_PROFILE_BASE64`.

## Reading crash reports

Crash reports that testers send from TestFlight (the "Share beta feedback" prompt after a crash) land in
App Store Connect. `clients/swift/Sources/AscCrashesTool` (the `asc-crashes` executable, CryptoKit only) fetches
them and writes one folder per report plus `index.md`, newest first, with the top frames of the crashed thread.

From an agent session, without the key on this Mac:

```
gh workflow run ios-crashes.yml -f since=2026-12-13        # optional: -f build=7 -f bundle_id=...
gh run list --workflow ios-crashes.yml --limit 1
gh run download <run id> -n ios-crash-reports -D crash-reports
```

`ios-crashes.yml` runs only by hand, reads App Store Connect with the existing `ASC_KEY_ID`, `ASC_ISSUER_ID` and
`ASC_KEY_P8` secrets and uploads the folder as the artifact `ios-crash-reports` (30 days). Each report folder holds
`crash-log.txt`, `comment.txt` and `report.md` (device, OS, app version, build, date). The tool never prints the key
or the token. Locally: `ASC_KEY_ID=... ASC_ISSUER_ID=... ASC_KEY_P8_PATH=... swift run asc-crashes --since 2026-12-13`
in `clients/swift`; `--bundle-id` selects another app (default `com.brianm998.mason.ios`), `--build N` one build,
`--offline DIR` reads recorded responses (the fixtures in `Tests/AscCrashesTests/Fixtures`).

API calls used: `GET /v1/apps?filter[bundleId]`, `GET /v1/apps/{id}/betaFeedbackCrashSubmissions?include=build`
(paged by `links.next`) and `GET /v1/betaFeedbackCrashSubmissions/{id}/crashLog` (`attributes.logText`). These names
come from memory of Apple's API reference and are checked only against recorded fixtures, not a live call.

### Symbolicating

`ios-testflight.yml` keeps the archive's dSYMs as the artifact `ios-dsyms-<build number>` (90 days). When a log's
frames show `0x... 0x... + offset` instead of symbols, `index.md` says so. Then:

1. `gh run download <testflight run id> -n ios-dsyms-<build> -D dsyms`
2. In the log's Binary Images, note the load address of `MasonIOS` (the first address of its line).
3. `atos -arch arm64 -o dsyms/MasonIOS.app.dSYM/Contents/Resources/DWARF/MasonIOS -l <load address> <frame address>`
