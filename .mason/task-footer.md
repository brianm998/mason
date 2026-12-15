How to work in this repository (the same as every earlier stage):
- Write docs/stages notes and a decision record in docs/decisions/ using the numbers MASON gives you. State plainly what you did not verify.
- Every source file starts with an SPDX line: `// SPDX-License-Identifier: GPL-3.0-or-later` (`#` in TOML, shell and Python); scripts/check-spdx.sh checks it.
- Commit with `git commit -s` (a DCO sign-off is required); never commit secrets or credentials.
- `cargo fmt --all`, `cargo clippy --workspace --all-targets -- -D warnings` and `cargo test --workspace` must pass, and so must `bash scripts/run-exit-scripts.sh`. Keep core, engine and scheduler free of I/O (scripts/check-pure.sh).
- Prove the change with cargo tests named in **Tests** (package, target, `--exact` names); the test step and the landing batch run them. Add an exit script (`sNNNN.sh` under scripts/exit) only for what a cargo test cannot do (it drives several real binaries, or builds the clients) and say in the stage note why a test could not.
- Do not weaken any test, limit or gate to make something pass. Changes to gates, guards, budgets, verdict logic or trust files (see docs/self-hosting.md) wait for the owner's approval; say in the submission why each one is needed.
- Do not touch any other pipeline or any repository other than this one.
