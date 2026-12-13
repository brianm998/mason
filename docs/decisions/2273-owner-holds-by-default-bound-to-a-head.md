# 2273: self-changes hold for the owner by default, bound to one head

Decision: `[self]` with no `holds` key is `owner`; `review` is an explicit opt-out. An unreadable change waits whatever `holds` says, under a key naming its head. The landing job resolves the branch head once; the gate, the hold and the pin use that SHA, and a branch that moved is gated again. The self-test fails a build whose protected scripted task does not stop.

Why: the review default let a protected change land unwatched, an approved `unreadable` hold covered every later unreadable state, and the approval hashed a branch name that could move before the pin.

Alternative rejected: a feature flag that skips the gate in some builds (no build may lack the gate).

Cost: every `mason` task touching a protected path now waits for the owner once the daemon updates; `mason task approve-protected N` pre-approves a protected-only change.

Not verified: behaviour against a live masond; the whole integration suite.
