# 2226: An environmental lint failure parks nobody

Decision: `lint_checks` (crates/daemon/src/landing.rs) retries a lint failure once when its
output matches registry/network marks and names no changed file; a second failure is a service
failure, not a red. Reason: batch #1443 parked #2353 for a crates.io config.json download error.
Trust: landing.rs guards batch splitting; owner approval needed.
