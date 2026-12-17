# 2811: stage-note format is checked once, not per exit script

The `Summary: ` line of a stage note is checked by `scripts/check-stage-notes.sh` over every
`docs/stages/sN.md`, with `docs/stages/summary-exempt.txt` listing the old notes that lack it (the
list may only shrink). An exit script no longer greps its own stage note, so a script that only runs
`cargo test` can carry `# mason: cargo-only` and be answered from the cargo-workspace run.
