# 2953: untested batches ignore the difficult cap and the hotspot rule

The cap and the overlap split exist to make a red batch's search cheap. A batch of only untested
tasks runs no suite whose red needs a search, so they only cost serial 20-30 minute batches
(17 on 2026-12-17). `crates/landing/**` is protected; the owner approved filing the task.
