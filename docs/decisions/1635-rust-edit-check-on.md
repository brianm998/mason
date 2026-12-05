# 1635: Turn on the Rust after-edit check in MASON's own definition

Status: accepted, pending owner approval (`.mason/**` is protected; task 1676).

Decision: `[edit_check.rust]` runs `rustfmt --edition 2021 --check --color never {file}`.

Why: a syntax error is otherwise found only by a `run_check` that waits for a slot and builds. rustfmt's formatting differences are not counted by the check, so only parse errors are reported; `--check` leaves the file untouched.

Consequence: each Rust edit costs up to 2 s (the time box); a missing rustfmt is silent. The measured count of reported errors is still to be recorded.
