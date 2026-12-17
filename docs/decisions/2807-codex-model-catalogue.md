# 2807: read Codex's own model catalogue

MASON reads the CLI's `models_cache.json` instead of keeping its own list of Codex models, so
the efforts a model takes come from the account's catalogue. No catalogue means the static list
(now with `ultra`) and the family rule for foreign names, as before. `EffortRetry` stays as the
fallback for a stale catalogue.
