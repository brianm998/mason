# 2810: a batch red only where the base is red lands

When every failing check of a batch is proven red on the base alone (`fix_base_reading` or the
search's `Settled::Base`), `raise_base` still records the known-red entries, the alert and the
base-fix task, but the batch no longer ends `failed`: the checks are excused as the base's own,
the note says so, and the batch goes on to promotion. A red the base does not reproduce still goes
down the ladder, because the proof is all-or-nothing (`base_proof`). The alert and freeze just
raised are not cleared by the batch's own "verified" step, so the `known_red_max` ceiling and
freeze keep holding later batches. The base-fix task's own batch is unchanged (`park_failed_fix`).

This changes a landing verdict in the protected `crates/daemon/src/landing.rs`: owner approval.
