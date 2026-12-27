# 3690: the landing fix session has one check tool

Task #3850.

## Decision

- The fix session gets `run_check` and no other pipeline tool. It runs named tests (at most
  20) of the batch's own suites, placed as landing places them. It never runs a suite whole.
- A green from it is a hint for the session. The repair still passes the gate and the
  trust review, and landing runs its checks.
- "No host can run the check" means: for every red suite of the definition, placement gives
  neither GitHub, nor this Mac (when it does not only coordinate), nor a node the project
  may use (busy or full counts as a host). Then no session starts, no attempt is counted
  and the ladder goes on.

## Trade-off

This widens what the session may do: it can now have code of its own, uncommitted, run on a
node or a GitHub runner before the gate and the trust reviewer have seen it. That is what a
develop step's `run_check` already allows, and verification of a repair runs it in the same
places. The alternative, a session that cannot test, spent the fix budget on no-fix answers.
