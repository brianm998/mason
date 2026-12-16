# 2656: map-aware ignorable paths

Decision: `ignorable` paths are still skipped without a coverage map, but with one they select
the tests the map records as reading or including them. Map format unchanged. Compile-time
inputs include cross-crate `.rs` files and run the binary whole.
