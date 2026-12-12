# 2244: an unpolled GitHub run is not a live run

**Rule.** `running_of` skips a non-node run with no poll once it is `stuck_min_ms` old.

**Why.** A poll runs in the step host; a run never polled after that long has none behind it, and
it blocked every automated restart of a silent host (#2393).

**Not done.** The run is not marked abandoned: that would not cancel the GitHub run or free its
pool unit. Cancelling orphaned runs needs an owner decision.
