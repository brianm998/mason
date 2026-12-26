# 3488: a time bound past `i64::MAX` is capped, not cast

Status: accepted (task #3793).

SQLite holds integers as `i64`. A plain `as i64` turns `u64::MAX` into -1, so a caller that meant
"no upper end" got no rows and no error.

The range reads of the introspection tables pass both ends through one helper that caps at
`i64::MAX`. No other caller in the tree gives `u64::MAX` to a time bound in `crates/store/src`, so
the other casts stay. `quarantine` expiry already caps its own value.
