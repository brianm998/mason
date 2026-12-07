# 1754: Release classification is pure and pattern-based

With trains, only a train's `tag` or `legacy_tags` make a release a product release; everything else is Other. With no trains, a tag is Versioned when it has an optional `prefix/`, `prefix-` or `v` and then `major.minor[.patch]`. Platform comes from `[train.assets] platforms` globs first, then from the asset name. Nothing here does I/O; storing and totals belong to D1 and D3.
