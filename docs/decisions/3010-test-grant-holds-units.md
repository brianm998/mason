# 3010: the test grant holds units

The test helper `Grant::test()` returns a grant holding runner units, so push tests pass the #3116 refusal. The production `Grant::attached()` and `ensure_units_held` are unchanged.
