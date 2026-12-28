# 3880: a fresh host owns its id's log

A suite's log and a GitHub run's record are both filed under the run id. When a local host is
about to start under an id that has no host, the earlier log and exit file are removed, and so
is a **collected** GitHub record (with `.where` and shard logs): left in place, a later GitHub
placement of the same tree would read the local output as that run's result.

A record that is not collected stays, since its run may be live. A host that exists keeps
everything, so reattaching resumes from the log. The cost: a collected GitHub result is not
kept once the suite runs here again under its id (#3972).
