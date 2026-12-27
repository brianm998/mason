# 3634: a new exit script must be end-to-end

`scripts/check-exit-census.sh` fails a script whose census class is not `e2e` (#3791). A check a
cargo test can make belongs in the crate, and a text check in `docs/exit-scripts/lint.toml`.

- `docs/exit-scripts/not-e2e-allowed.txt` names the scripts that existed before the rule. It may
  only shrink: an entry whose script is gone or is now `e2e` fails.
- The list is protected, so a task cannot exempt its own script without the owner's approval.
- `*-real.sh` and `*-manual.sh` are exempt.
- The class comes from `census.tsv`, which is not protected; a row edited by hand to say `e2e`
  passes, and the reviewer has to catch it.
