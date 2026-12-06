# 1679: a lost orphan keeps its reason

Decision: prepare merges only the fields it sets into the live job, and a cancel
that lands during prepare ends the job as cancelled without starting a phase.
The test is not changed to wait for prepare.
