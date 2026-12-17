# 2730: a planned restart is announced, with the due time taken from the monitor's clock

Status: accepted.

The `Restarting` frame carries `expected_back_ms` (epoch ms) and `planned_downtime_ms`. The monitors count down from the time they received the frame plus `planned_downtime_ms`, not from `expected_back_ms`, so a remote monitor whose clock differs from the daemon's still shows the right seconds. The frame is sent in-band on the existing sockets and the announcer waits at most 2 s for the sessions to flush it, so a stuck client cannot hold up the exec or launchd's stop.
