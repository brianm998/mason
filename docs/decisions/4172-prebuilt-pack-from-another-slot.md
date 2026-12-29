# 4172: a shard in another slot than the build's builds for itself

Summary: when a prebuilt pack was built for another target directory, `scripts/test-shard.py` builds in its own instead of stopping.

## Decision

A node's share is built once (decision 2925) and its shards may run in other slots, each with its
own target directory. A shard whose target directory is not the pack's builds the tests and the
helper binaries there, as a run without a pack does. A shard in the build's slot, and every GitHub
runner, still uses the pack. Nothing is ever written into a target directory that is not the run's
own, so decision 2923's rule stands; only its "else the run stops" is replaced.

## Why

The refusal made every such shard red with no failing test, so a base check called a green base red.

## Not done

Placing the pack into the build slot's directory would overwrite what that slot is building. The
tests bake that slot's paths in (`CARGO_BIN_EXE_*`, `CARGO_MANIFEST_DIR`), so the pack cannot be
run from elsewhere. Building once per slot in `node_split` would change how the node is loaded.
The cost here is one more build in each other slot, incremental against that slot's cache.
