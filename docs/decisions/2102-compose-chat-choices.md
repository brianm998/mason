# 2102: Compose chat choices follow the Swift rules

The Compose monitor mirrors the Swift chat: only the newest unanswered card of an open session takes
input, an answer is sent as an owner message with `answers = <card id>` (queued while a turn runs),
and Tab uses the newest suggestion row or else the open card's recommended label. A multi-select
sends the checked labels joined with "; ". The protected `clients/features.toml` edit flips
`compose` to done and drops the now-false `compose_reason`.
