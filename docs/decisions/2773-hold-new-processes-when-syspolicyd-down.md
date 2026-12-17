# 2773: hold new non-Apple processes while syspolicyd is down

Owner decision 2026-12-15: when `syspolicyd` is missing for more than 2 samples, hold every new
non-Apple pipeline process rather than start it to hang. The hold sits in `spawn_group`, the one
spawn path of compiles, agents and step hosts, as a process-global flag so no scheduler change is
needed. Waiting there is not stall time: the watcher's clock restarts while the flag is on.
Limits are listed in docs/stages/s3020.md.
