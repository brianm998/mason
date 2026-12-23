# 3341: a takeover does not wait for batches a restart reopens

Status: accepted (owner approval needed: update.rs takeover rules).

A takeover waits only for work a restart would lose. Reopen (#2033, #3346) now covers verifying,
fixing, promoting and stacked batches, so `blocking_batches` excludes any batch `classify` accepts.
The phase rule `takeover_waits_for` is unchanged; the record check is added on top, so a batch with
no record is still waited for, and Update now still abandons it. A record marked not to reopen is
now read before the promoting-after-a-red-round rule, so the abandoned batch's note names the owner's
Update now. In `PROTECTED` (crates/daemon/src/protect.rs) this touches `crates/daemon/src/update.rs`
(guards: updates, rollback, no downgrades); `crates/daemon/src/reopen.rs` was not seen listed there.
