# 2628: sharded runs follow the narrowing

Decision: name filters after the cargo template's `--` select which listed tests a shard runs; they are no longer passed to libtest on every shard.

- Matching is substring, or equality when `--exact` was given. `--exact` is always passed to the executable with the explicit names.
- A name that matches nothing in the full listing is reported, never failed: `min_tests` and the suite parser decide.
- Flags are passed exactly as received.
