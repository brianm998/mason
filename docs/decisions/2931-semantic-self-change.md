# 2931: a scanner change skips the old scanner's send-back

The landing pre-check runs the scanner compiled into masond, so a task fixing a false finding in
`crates/landing/src/semantic.rs` was judged by the scanner it fixes (#3036). A task whose diff
touches that file now keeps the findings as a note and goes on to a batch; every other task is
sent back as before. `landing.rs` is protected; the owner asked for this change.
