# 2099: fix the two warnings, no suppressions

Decision: a closure literal and `nonisolated` constants fix the warnings. No `@preconcurrency`,
`@unchecked Sendable` or suppression is used, so the package keeps building in Swift 6 mode.
