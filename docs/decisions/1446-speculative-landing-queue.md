# 1446: the landing queue stacks batches speculatively

Status: proposed (changes landing's verdict logic and protected files: owner approval).

## Context

A ready batch waited for the running one. Zuul's dependent pipeline tests each change on top of the ones ahead of it and re-parents behind a failure; Prow Tide counts a result only against the current base commit; Mergify sizes batches by how often they fail.

## Decision

- Opt in with `speculate = N` in `landing.toml`; 0 is the default and changes nothing.
- A batch is stacked only when `parallel` would otherwise make it wait, one behind each running batch, while fewer batches run than the window. The window starts at 2, grows by one after a batch lands without going red, halves when a batch goes red, and stays between 1 and N.
- With speculation on, a batch holds at most `max_size` times the green share of the last 20 batches, at least 1. A `max_size` of 0 (no cap) is left alone.
- Nothing a stacked batch finds is acted on (no promote, no blame, no park) until the base holds the exact commit it was built on. A fold by the batch ahead makes another commit, so the stacked batch is tested again even if the fold touched nothing it touches.
- A red cancels what is stacked on it at once, even if a rerun later finds it green; the stacked batch rebuilds on the nearest batch ahead that never went red, else on the base. It may then run beside the red batch although they overlap; the ordinary fold and re-verification covers whichever lands second.
- No speculation under a freeze, in the pull-request modes (the host merges), or on a forced batch.
- The window and the history are in memory; a restart starts them over.

## Consequences

- Runner minutes are spent on trees that may be thrown away.
- A red batch can briefly run beside the batch that was behind it, past `parallel`.
- Once a batch is past the speculation gate, a base that moves again is handled as before (`needs_reverify`): the stricter "same commit only" rule applies to results taken on unlanded commits.
