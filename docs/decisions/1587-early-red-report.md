# 1587: report a failure to the develop agent as soon as it shows

**Context.** `run_check` answered once, when every suite had ended. On #1568 a script failed after 3-4 s and the agent waited about an hour; on run 47013392106 the failures were seen at 02:18:07 and the job ran to its 58 minute limit.

**Decision.** For runs whose output MASON receives as it is printed (this Mac and nodes), the waiting call is answered `STILL RUNNING` with the failing names and digest as soon as a failure line shows. The check goes on and a same-argument call attaches to it. A call on a changed tree, after a failure was reported, ends the unfinished run: it answers FAILED "ended early", and is never green, never saved as a green, never recorded as a red sighting or known red, never proof. The test step and landing never stop early.

**Why not stop the check at the first failure.** The agent may want the rest of the run; and a run ended by MASON on its own would be a new red verdict. Only the agent's own change of the tree ends it.

**Consequences.** `cargo-only.sh` now streams group output. GitHub runs are unchanged until a job-log poll is added (owner decides the API budget). Owner approval: new protected `scripts/exit/s1597.sh`; "ended early" counts as red.
