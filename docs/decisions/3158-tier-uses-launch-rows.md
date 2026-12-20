# 3158: internal sessions leave launch rows

Decision: internal MASON sessions record a `step_launches` row (kind `internal`, run 0, step =
the use's name) so the tier counts include them, and one table (`tier_uses.rs`) names each
use's tier so the Providers list cannot drift from what runs. Task-scoped readers skip these
rows. Owner decisions of 2026-12-19 (per-adapter mapping, nine cells plus diagnose rows, idle
after 30 days) are as in task #3312.
