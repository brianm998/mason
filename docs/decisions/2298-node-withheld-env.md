# 2298: A node says when it withheld a variable

A node clears every job's environment. A missing-tool failure on reelvault was read as "no SDK on
the node" although the node had `ANDROID_HOME`. Decision: pass the Android SDK variables like
`JAVA_HOME`, and append a `node: this node sets NAME, but the job did not get it` line (names only)
to a failed job's output when the output names a withheld variable; `node_cannot_run` includes it.
`prompts.rs` is protected and unchanged. Not verified: behaviour on a real node.
