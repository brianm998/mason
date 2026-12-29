# 4196 — Count scratch worlds by run

A suite that fans out into several test binaries must have one share.
MASON passes MASON_TEST_RUN and sets MASON_TEST_LANDING to 1 only for a
pre-landing batch. Unnamed processes count separately. The machine pool
uses node_test_worlds. A smaller positive MASON_TEST_WORLDS caps the run
across its processes, without restricting which slot files it can use.

Use the existing slot and process locks. A held process file records the
run, landing bit, held count, waiting bit and run cap, separated by tabs.
An empty legacy file counts as an unnamed process. A short nonblocking
admission lock serializes a census and acquisition with immediate attempts
that bypass the waiting queue. Kernel locks remain the authority on liveness.

Round ordinary shares up. A queued landing has priority up to half the
pool (rounded down, at least one), bounded by its own cap. Allow a first
slot per other run where capacity permits. Never revoke existing holders.
The existing nested-world and timeout fallbacks still allow a world to
proceed without a lock to avoid deadlock.
