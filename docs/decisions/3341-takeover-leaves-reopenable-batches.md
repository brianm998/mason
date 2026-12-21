# 3341: a takeover does not wait for batches a restart reopens

Status: accepted (owner approval needed: update.rs takeover rules).

A takeover waits only for work a restart would lose. Reopen (#2033, #3346) now covers verifying,
fixing, promoting and stacked batches, so `blocking_batches` excludes any batch `classify` accepts.
The phase rule `takeover_waits_for` is unchanged; the record check is added on top, so a batch with
no record is still waited for. `PROTECTED` was not checked for this repo here; update.rs and
landing restart rules are the trust files this touches.
