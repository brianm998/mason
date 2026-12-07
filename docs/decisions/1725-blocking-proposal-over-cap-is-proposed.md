# 1725: a blocking proposal the weekly cap refuses is proposed, not held

Status: decided in task #1721; no limit or trust file changed.

## Decision

A `blocks_task` proposal from an agent that `selfguard::check_filing_as` refuses is filed as proposed, like a review filing (decision 0046): it spends no limit and the rollback cooldown still refuses it. The task that filed it, if it fails, is retried by itself once the proposal lands. Non-blocking proposals keep the hold of #1494.

## Alternatives

Raising or exempting the cap would change `selfguard.rs` (protected) and the limit itself.
