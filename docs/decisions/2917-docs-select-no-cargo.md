# 2917: docs select no cargo suite

Summary: docs and markdown map to guards and exit-census, not cargo-workspace; client swift/compose sources are ignorable.

No cargo test reads `docs/**` or markdown outside what `guards` and `exit-census` already check, and
a docs change ran 11,015 cargo tests. Reversible by restoring the two impact lines.
