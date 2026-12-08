# 1786: Release download totals count from the first snapshot

Status: accepted (stage 1796, release-downloads series D3).

GitHub reports only a cumulative `download_count` per asset, so history can begin only when MASON first looked.

## Decisions

- **Tracking start** is the earliest `seen_at` of a repo's snapshot rows (the table keeps only the latest poll time). An asset first seen then has `before_tracking` = its first count; an asset first seen later is new and counts wholly as tracked (`before_tracking` = 0).
- **A fall is never negative.** A step down is clamped to 0 and counted in `lowered`, with a note. A re-uploaded asset has a new id and so starts as a new asset. `corrections` (signed) is what falls took off, so `before_tracking + since_tracking + corrections = total` always; it is 0 when no count fell.
- **Buckets** are UTC days, Monday weeks and months, each the sum of the rises that were seen in it, so a rise is dated when it was seen, not when it happened. Platform comes from `platform_of` with the train's `[train.assets] platforms`.
- **Shown releases.** Other-class releases are left out unless `other=1` (CLI `--all`); `release=TAG` shows that release whatever its class. Totals, platform totals and buckets cover the shown releases only. `since=ms` limits the bucket rows, not the totals.
- **Windows.** `last_7d` and `last_30d` count steps seen within that many days before the last poll of the project's repos.
- A project without a release.toml, or one that does not parse, uses the version-like rule; an unknown `train` is a 404.
