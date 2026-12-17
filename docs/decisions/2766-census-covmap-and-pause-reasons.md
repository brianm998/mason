# 2766: census rows get stated reasons, not baseline entries

Decision: the seven names missing or `none found` in the census get HAND reasons in config-census.py and the census is regenerated. census-baseline.txt is not extended, because listing names there would hide the gap.

- `docs/config/census*` is protected, so it is C0 in .mason/tiers.toml.
- Not verified: the daemon test run (the batch_flex_lease failure is unrelated).
