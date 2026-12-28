<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 3937: a hang takes the verdict of the test it names

A `world_slot_hung::<test>` case is not red when all of these hold: `<test>` was selected for the
immediate rerun, the rerun (in place or its own job) reports it as passed, neither it nor its hang
failed there, and, for the change's own test, it passed the further reruns too (#2390). It is then
flaky and counts as a flake of `<test>`.

Otherwise it stays red: not rerun, failed, hung again, or the rerun was cut off before reaching it.
Being absent from the rerun's failures is not enough, unlike for an ordinary test.

`world_slot_leak::` is unchanged: a leak is judged from the run that produced it.

The cost: a hang that only happens under load lands, and is left to the flake count and
auto-quarantine to get fixed.
