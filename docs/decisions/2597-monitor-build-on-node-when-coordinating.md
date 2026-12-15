# 2597: build the monitor on a node when the coordinator only coordinates

The monitor is proved by `swift-clients` on a node; building it on the coordinator's older Swift
can fail on code the node accepted. Under `coordinator_only` the in-place build is now handed to
a node whatever the local lease says, so the toolchain matches. A local failure names the gap.
The newest green node run is used as proof rather than the exact commit's: simple, and the notice
is advice, not a gate. `update.rs` is untouched.
