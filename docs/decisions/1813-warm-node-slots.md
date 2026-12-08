# 1813: Node builds stay warm by slot key and one build directory

Status: accepted (stage 1823).

## Decision

- A job with no task is keyed by its kind, derived from its id on the node (`kind_key`). A coordinator change would work only after every node updated; the id already carries the kind.
- The slot map is a JSON file in the node's data folder; losing it only costs warmth.
- The suite scripts build in the directory of the registration's `test` command by setting `CARGO_TARGET_DIR` to the same expression, instead of editing `.mason/mason.toml` (protected) or the registration.
- Owner option, not depended on: one `CARGO_TARGET_DIR` for every command of a run in place of `--target-dir` in `test`.
