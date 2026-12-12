# 2309: landing fast-forwards the registered checkout's base

Context: task 2587. With a remote, landing only pushed, so the checkout in the registration's
`path` fell behind and the release gate (local base equals remote's) refused every build.

Decision: after each successful promote with a remote, and before the release gate, bring the
local base up to the remote's by fast-forward only (`sync_local_base`). A checked-out base is
moved with `git merge --ff-only`, which refuses rather than overwrite uncommitted tracked
changes; an unchecked-out base with a compare-and-swap `update-ref`. A base with commits the
remote lacks is never touched. The sync is best effort: it never fails or retries a landing.

Rejected: resetting or stashing the checkout (it would destroy the owner's work); changing the
gate to accept a stale base (the gate protects a build from an unpushed or old base).

Consequence: the owner's checkout moves forward after landings, by merge, when it is clean. A
checkout with local commits or conflicting edits stays put, and the gate says why.
