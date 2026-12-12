# 2186: known-red is an expiring debt matched by error

Decision: a test red at the base excuses a later red only when it fails the same way (equal non-empty normalised first error; an entry with no error recorded matches by name until its next sighting fills it in). Base-ledger entries expire 14 days after the first sighting and are never renewed automatically. Landing batches read the ledger, not `suite_red`. More than `known_red_max` (default 20) live entries freeze landing (source `known-red-ceiling`, fix tasks pass), and the header shows the count.

Why: name-only matching let a change that breaks an already-red test in a new way land as "also failing at the base", with no limit on how many such excuses pile up.

Trust: the verdict, `suites.rs`, `landing` config and `.mason/landing.toml` changes are in PROTECTED paths and need the owner's approval.

Unverified: behaviour on a real landing run; whole-suite baselines still match by name.
