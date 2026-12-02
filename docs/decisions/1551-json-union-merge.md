# 1551: key-wise JSON merge for conflicted catalogues

Decision: `.mason/landing.toml` may set `json_union = [globs]`. A conflicted file matching a glob is merged key-wise by `crates/landing/src/jsonunion.rs` before the configured `resolver` runs, in the batch merge and in the batch's develop fold (`git::catch_up_with`).

Why: Star tasks that add UI strings all edit the same 22 catalogues and park on conflicts that are two sides adding different keys (#1506, #1508, #1513, #1516). A union needs no judgement.

Rules: all three versions must be JSON objects with no duplicate keys, and each key is added, changed or removed on one side only, or changed identically on both. Otherwise the conflict goes on as before. Ours' key order and layout are kept; theirs' new keys follow the nearest earlier key of theirs. The dropped-lines audit still runs on the result. Off unless a project lists globs.

Trust: `crates/landing/**` is protected; this waits for the owner.
