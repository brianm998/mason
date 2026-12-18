# 3007: test grants hold their units

Decision: the two failing tests use `Grant::borrowed(None, units_for("ubuntu-latest", 1))`.
`Grant::test()` and `ensure_units_held` stay unchanged, since many other tests rely on them.
