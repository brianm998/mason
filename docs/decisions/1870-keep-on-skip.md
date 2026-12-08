# 1870: cheap static suites survive a skip

A step or all-tests skip no longer covers a suite with `keep_on_skip = true`; only `suite:<name>` does. `fmt` and `clippy` carry it, because they cost about 2 minutes and their reds otherwise surface only in a landing batch, which then splits. The change makes skips run more, never less. It touches protected files (suites.rs verdict logic, .mason/mason.toml) and needs the owner's approval.
