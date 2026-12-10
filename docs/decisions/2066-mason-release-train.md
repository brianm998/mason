# 2066: MASON releases as one `mason` train

Status: accepted

The owner decided in release setup session 266 that MASON has one train, `mason`. It covers the CLI and daemon packages, both monitors and the iOS monitor on TestFlight, all on the workspace version in Cargo.toml. Each build gets its own tag, `v{version}-{build}`, and the older `v{version}` tags are read as history only. The build number starts at 1 (floor 0) because TestFlight has never seen the iOS monitor app. Only private destinations are used (GitHub draft, notarized, TestFlight). Superseded drafts are kept. The nightly and drained triggers stay off and live in the registration. The asset list follows release.yml's EXPECTED-ASSETS block plus `SHA256SUMS.minisig`, and a test keeps the two files in step.
