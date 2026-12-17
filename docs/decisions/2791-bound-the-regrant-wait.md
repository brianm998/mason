# 2791: bound the wait for a re-asked runner grant

A step that waits on GitHub for runner units it was not granted waits at most the suite's own time
limit. Past it the run moves to a node with room, or ends as no result (infrastructure), which
charges no attempt. The wait is recorded as a capacity wait of the task while it lasts.
Alternative not taken: wait forever (hours-long silent waits, restarts by health that re-enter
the same wait).
