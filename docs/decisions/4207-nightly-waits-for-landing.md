# 4207. What counts as a ticket about to land

A release built just before a ticket lands leaves it out until the next
night. Waiting until nothing is in flight would never end, so the nightly
scheduler waits only for a ticket with an estimate that falls before the
train's last safe start. An estimate at that time or later does not count.

The estimate is a live batch's green finish (a red batch includes its red
round), a queued group's forecast, or, for a task in review or testing, the
project's median time from that state to landed less the time already spent
there. The median is taken over the 40 most recent merges, one sample per
task from its final visit to the state. With fewer than five samples the
time is unknown, and unknown means do not wait.

Held or paused tasks, tasks waiting on a person and tasks not yet past
developing never count. The estimate is recomputed on every tick. A task
that is past its median is expected "now", and the release still starts at
the last safe start.
