<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# 3342: flaky integration tests wait for the effect they read

Status: accepted (task #3557, stage s3589).

Context: ten daemon integration tests redden most landing batches and pass on rerun.

Decision: fix them in the tests, not by quarantine. Each wait covers every fact the test then
asserts, a helper retries what a parallel test can disturb (a process-wide, capped note list), and
guards are widened. No assertion is deleted or weakened and no timing is asserted.

Consequence: the pass rate under load is unmeasured here; see the stage note.
