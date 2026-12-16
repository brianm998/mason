# 2644: a base-fix task is judged on the merged head

The base's red is what the fix task exists to cure, so blaming the task for it freezes landing
for good (#2854 failed four times). Its red checks are re-run on the merged head: green lands.
Still red goes back to the task's agent (sent back, not a landing failure, which only retries the
same landing) with the exact `suite/test` names. Alternative not chosen: landing a fix whose red
set merely adds nothing new, which would leave the freeze in force.
