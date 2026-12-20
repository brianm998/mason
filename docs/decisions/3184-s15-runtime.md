# 3184: s15 runtime

Decision: run the landing_modes tests in one process and narrow the engine and
store runs to `--test matrix` and `--lib codec::`.

Why the narrowing still covers the stage: step 4 of s15 claims the tracker
event (TrackerEdited) is handled by state and round-trips through the store.
`crates/engine/tests/matrix.rs` is the state-by-event matrix and
`crates/store/src/codec.rs` holds the encode/decode round-trips. Other engine
and store tests are covered by the workspace run and are not part of this stage.
