# 3718: an expired quarantine gives way to a base red

## Decision

When a test is seen red on the base and its row in the `quarantine` table has expired and its
source is not `base` (an owner's or a flaky quarantine), the row is replaced by a new base entry
and counts as added.

An expired `base` entry is still only touched: decision 2186 lets those expire for good, and an
alert covers them. An unexpired owner or flaky row is left in force.

## Why

Such a row excused nothing, yet it kept the base red out of the ledger, so each batch that met the
red blamed its own members.

## Trade-off

The replaced row's owner, reason and note are gone from the table. It was no longer in force.
