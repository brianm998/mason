# 2598: Create's reason names what the owner does

Decision: the reason under the disabled Create button says "Waiting for you to confirm the brief in the chat." and owner-actionable reasons (this one and open setup steps) use the attention colour; other reasons stay muted. The agent calls `ready_to_create` only after the owner's yes, so the wait is the owner's.
