# 1829: The release views are computed by the daemon from the snapshot and the records

Status: accepted. Task #1690, part of the releases series (decision 1644).

## Decision

The Releases and Release views are built by pure functions of the world and the accounting
snapshot. The version plan is stored in the snapshot (worked out on the refresh thread from the
local tags and the base commit), never worked out while a view is built. A view never runs git
or the network, and clients draw what they are given.

## Why

Views are rebuilt on every event and for every client; git or `ls-remote` there would stall
them. The functions take the world and the snapshot, not the daemon, so goldens are built from
events with fixed times and no clock.

## Consequences

- The next build shown can lag the one a start will use: the view skips the remote's tags and
  the hooks. A start still uses `gather`.
- Goldens live in `schemas/golden/releases/` and are edited by hand; no test writes them.
- Fields owned by later tasks (setting up, outlook, plans, triggers) stay empty until then.
