# 2670: the iOS Release build runs nightly and on release paths

Amends 2300. `make ios-release` (5.4 minutes of a macOS runner) ran on every `ios.yml` run. It now
runs on a nightly schedule (03:17, `develop` only) and when a change touches a release path:
`clients/swift/ios/project.yml`, `Package.swift`, `Package.resolved`, `.github/actions/ios-setup/**`,
`.github/workflows/ios-testflight.yml`, `.github/workflows/ios.yml` (`scripts/ios-release-paths.sh`).

Reason: the Release build exists to catch a Release-only compiler crash before the TestFlight
archive (2300); the testing audit of 2026-12-14 (F7b) put the cost at 3.6 macOS-hours a week.
Source edits seldom change whether the compiler crashes; toolchain and package changes do.

Cost: a Release-only crash caused by a source edit is found up to a day later, by the nightly run.

Not verified: the workflow itself (it runs on GitHub only).

Amended 2026-12-29: the nightly run left GitHub, whose macOS runners were often never assigned. The
suite `ios-macos` (`scripts/ios-nightly.sh`) runs the simulator build, the unit bundle and the Release
build on masond's Mac, in the registration's `nightly-mac` schedule. `ios.yml` has no schedule any
more; pull requests and pushes run it as before, on GitHub's Xcode 27.2.

Amended 2026-12-29: `ios.yml` no longer runs on a push to `develop`. Its three checks are the ones
`ios-macos` runs nightly; `ios.yml` runs on pull requests and by hand. A break that lands on
`develop` is now found by the nightly run, up to a day later, release paths included, and a change to
`.github/actions/ios-setup/**` is checked by a pull request or a run by hand only. `ios-unit` loses
its `ci_jobs`, since no run of `develop` has that job any more.
