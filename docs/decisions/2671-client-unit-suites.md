# 2671: client unit suites, features.toml selects only conformance

Decision: `clients/features.toml` selects `client-conformance` alone; `android-unit` and
`ios-unit` suites run the Android and iOS unit tests before landing, selected by their source
paths. Why: every client task edits features.toml and paid for four client suites that never read
it, while the Android and iOS tests ran only after the push. Gate change (suite selection) needs
the owner's approval.
