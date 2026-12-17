# 2881: the reviewer's verdict rides on the approval view and a retry message

Status: accepted (#2941)

## Decision

The review is stored as JSON in the `reason` of the `trust_review` intervention and joined to the hold by the diff hash, so no store migration is needed. The card's kind says what the reviewer did (`review-objection`, `review-unsure`, `review-failed`). "Send back" is the existing retry with a new `message` field carrying the concerns, not a new command, so the daemon's retry rules (owner only, run seen) apply unchanged. Reject stays on the card because rejecting a hold cancels the task.

## Not decided

A reviewer's approval of its own files still asks the owner; it is shown as `review-unsure`.
