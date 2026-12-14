<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2545 End scratch daemon work at teardown

Long-lived idle waits hold the state they need independently of the daemon. The landing coordinator drops its daemon reference before it waits on the queue generation, preserving the wake between a queue scan and its wait. Explicit shutdown and daemon drop notify the same waiters. An attached controller stops reading when its daemon stops. The step host keeps its process and journal available for takeover. The integration fixture signals shutdown before it reaps its step hosts.

A process may leave descendants holding its output descriptors. Unix opens unlinked capture files and reads up to the file size observed when collection starts. Child writes have their own file offset. The pipe implementation still provides capture on other platforms.

The owner approved the Unix capture change in `dcaf736c3` on December 13, 2026. The follow-up uses tempfile-managed capture files with independent offsets and adds a regression test. The protected coordinator change needs owner approval because landing queue waits and in-flight batch boundaries live in `crates/daemon/src/landing.rs`. Shutdown wakes those waits and leaves unfinished work for recovery. The protected self-guard change makes a job waiting for owner approval wake on shutdown. It uses the existing path for an ended wait and leaves the hold pending for recovery.
