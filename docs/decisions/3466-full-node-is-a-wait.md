# 3466: a full node is a wait, not a failed attempt

**Context.** A node with no free job slot answers 409. `start` returned that as the same
`Fail::Environmental` as a broken node, so `execute` counted it, and 8 refusals in a row ended the
run as "no result (infrastructure)". Waiting runs see the same free slot in the last poll, so all
but one are refused.

**Decision.** `start`'s message says when a node was merely full (it answered 409, or its last
poll says every slot is taken and it was not asked). `execute` then waits as `Why::Full`, on the
task too, without adding to the failures or setting the time of the first one. The next try comes
after a doubling rest, up to 16 polls. A full node beside a broken one is a wait. `MAX_ENV_FAILS`
and the time bound of #2925 are unchanged; `stop` and the step's limit still end the wait.

Every 409 counts as full, whatever reason the node words it with, as `start` already read it.

**Kept.** The message still begins "no node had room", which a split run reads (#1252).

**Known limit.** After a real failure, the #2925 time bound still runs while the run waits for a
full node, as it did for a node polled full before this change.
