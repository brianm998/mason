# 1992: wait for the develop step alone

The test fixes its setup rather than the daemon: the sweep rightly refuses to trim while any step of the task is live, so the test must wait until only the parked develop job remains. No timing assertion was added.
