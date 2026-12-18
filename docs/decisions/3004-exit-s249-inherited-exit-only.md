# 3004: s249 does not inherit MASON_EXIT_ONLY

The runner under test in s249 selects by `MASON_EXIT_SELECTION_FILE`; an inherited
`MASON_EXIT_ONLY` overrides that and makes the run select nothing. s249 now unsets it. The runner
itself is unchanged, since `MASON_EXIT_ONLY` is its documented input.
