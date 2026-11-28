# 1325: balance exit-script shards on the selected scripts

## Problem
The shard plan covered all scripts of the directory and was then filtered to the selected ones, so selected scripts landed wherever the whole plan put them (shards of 62/50/43/9 min seen). Only 30 scripts had weights; the rest counted 60 s.

## Decision
1. Every shard computes the same selection and splits only it, heaviest first onto the lightest shard. Deterministic; each script on exactly one shard.
2. The runner prints each script's run time; `record-exit-weights.sh` keeps them in a measured weights file that overrides `weights.txt` in the plan.

## Trust files
`scripts/run-exit-scripts.sh` and `scripts/exit/**` (s1335.sh) are protected; the owner approved this change on 2026-11-27 (pipeline-health review). No limit, budget or gate is changed.

## Not verified
Daemon-side recording is not wired; no GitHub run was observed.
