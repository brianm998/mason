# 3012: every protected path is C0

Every path in `PROTECTED` (`crates/daemon/src/protect.rs`) is C0 in `.mason/tiers.toml`.
`code_tiers::every_protected_path_is_c0` is the guard; a new protected path needs a C0 rule
in the same change.
