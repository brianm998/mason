# 1633: a lost node's alert names the cause, and an owner-set command may reconnect it

Status: accepted (task 1657).

Decision: the lost alert includes the address, the error and the loopback hint. `[nodes.<name>] reconnect` in the owner's own `daemon.toml` is run by the daemon with `sh -c`, 60 s limit, at Lost and at most every 15 minutes while lost. Nothing runs without it. Only `daemon.toml` can set it; no repository file or task can.

Why: marmot was lost five hours behind a dead local relay and only a person could restart it.

Consequence: the result ("exit N", "timed out") shows in the alert and the log. Not recorded in the store event log.
