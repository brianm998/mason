# 2608 — Observe link inputs independently of pushed views

A sidebar title or task log update can leave every link destination unchanged.
Keep the union of sidebar and detail IDs, its hash and the ordered CI links in
one observable snapshot. Compare sets on equal hashes to handle collisions.
Both hits and misses read the snapshot. Cache entries belong to that snapshot
and are cleared when it changes. Held sidebars also supply IDs before publication.

Use a last-use counter per cached text. Hits update one entry and a full cache
scans at most 512 entries to evict the oldest. This bounds eviction work and
avoids maintaining a separate linked list. Plain lines bypass insertion.
The bound is by entry count, so memory consumption still depends on text sizes.

For a fixed CI label list, scanning work grows linearly with text length.
The longest task exclusion plus one preceding character bounds case conversion.
Tests count scanner work and compare output. Live memory use and UI latency
were not measured.
