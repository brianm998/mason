# 1890: tool calls are replayed by call id and answered once

Decision: `mason-mcp` gives every call an id and sends it again when the controller dies mid-call; the controller stores each answer by id (file in the task folder) and returns it for a replay without applying the call. While `<data>/takeover` exists a call waits up to 15 minutes; otherwise the 30 s / 180 s windows stay.

Why: after a takeover agents got "controller unavailable" for `submit_change`, `submit_review` and `ask`, and could not safely retry. The replay rules live in `contract.rs` (PROTECTED, contract) and wait for owner approval.

Rejected: replaying terminal tools without ids (a second `submit_change` is refused as a second terminal call).
