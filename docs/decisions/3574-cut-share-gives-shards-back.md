<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 3574: a cut node share gives its shards back with a fresh limit

**Decision** (#3848). When a one-slot node share is cut at the check's limit and at least one shard
finished, the unfinished shards run elsewhere (GitHub, else a new node job) under the limit anew.
A split run cut between shards with nothing failed is no result, never the task's red.

**Trade-off.** A check can now take longer than one limit, bounded by one limit per finished shard.
The other choice, scaling the one job's limit by its shard count, would let a hung test hold the
slot that many times longer.

**Rule kept.** An unfinished shard never counts as green: its part is dropped and it runs again.
