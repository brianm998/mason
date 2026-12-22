# 3323. Ignore the daemon's idle note when checking for activity

The silent sweep checked a step, wrote a fresh idle message and then asked the restart guard to check again. The message itself could veto the restart. An old note could also block a later manual request.

Health and the restart guard now share the same filter for the existing `IDLE_NOTE` prefix. Health can still count an answered poll while a job runs. The guard uses the last real change and retains its checks for host output, open remote runs and waits.

Write the note only on refusal, without nesting previous idle notes or overwriting fresh work. Record the reason separately as `silent_restart_refused` so it survives even if the original run has closed. A refusal leaves the retry allowance available for a later sweep.
