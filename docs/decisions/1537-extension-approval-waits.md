# 1537: an unapproved extension is a wait for the owner

Decision: a plugin step on an unapproved extension waits (no round spent, no slot held) instead of failing, and raises an owner alert naming the approve command. Agent cards may not offer "I have approved it" for an extension. Approval stays the owner-only endpoint; an answer is never taken as the approval.

Trust: one line added to `crates/daemon/src/attention.rs` (PROTECTED) to list the alert; `is_owner` and `answer` are unchanged. Needs the owner's approval for that file.
