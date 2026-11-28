# 1335: crash boundaries are sampled per run

Owner approved on 2026-11-27 (pipeline-health review). Task and check runs visit one rotating
quarter of the crash boundaries, chosen by run id; full runs (`MASON_CRASH_ALL=1`, nightly) visit
all. This lowers what one per-task run proves; the union over four runs proves the same.
Alternative: fewer boundaries permanently (loses coverage). The `~ledger` gating was left out;
see docs/stages/s1345.md.
