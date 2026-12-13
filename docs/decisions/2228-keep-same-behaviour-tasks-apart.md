# 2228: keep tasks that change the same behaviour apart

Status: accepted (touches the batching guard in plan.rs and landing.rs; owner approval needed).

Batch #1443 held two fixes of one warning in different files and spent hours red. Footprints
by file missed it although assembly had reported the resolved conflict.

Decision: batch forming never puts two tasks in one batch when (a) assembly resolved a conflict
between them, (b) they add or change a test of the same name, or (c) they change a same-named
file (other than lib.rs, mod.rs and similar) in another directory. The later one lands in the
next batch, on top of the first. Sharing the very same file is still allowed, as before.

Cost: fewer tasks per batch when names collide. Not verified on a live queue.
