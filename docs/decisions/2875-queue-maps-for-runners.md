# 2875: queue the coverage maps for runners

Decision: both map passes always open their lease; after a 600 s wait the broker ranks it at the holding rank (ahead of task work, behind landings and persons). Rejected: a dedicated reserved unit (it would idle most of the time), and waiting at the old rank (the pool is full nearly always). Follow-up: a "waiting since" row in `mason resources`.
