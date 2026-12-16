# 2801: scope semantic struct matches by crate

Decision: match literal sites by defining crate and import root, not by name alone. Visibility
is not recorded: a private struct is never imported from another crate. Multi-line `use { }`
lists are missed, which loses a finding rather than inventing one. Cross-crate-only findings are
advisory; between-task findings stay blocking.
