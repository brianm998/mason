# 2990: ledger re-runs of one project share one run

Status: accepted (#3120)

Context: each fix task with known-red entries made its own re-run at the suite's full shard count;
25 of them queued for 1 h 26 min for four units each.

Decision: re-runs of one project that wait for their lease are one run with at most two shards;
the tests of all entries are named in its command and each entry is credited (lifted or reopened
under its own fix task) from the shared result. The change is in `crates/daemon/src/suites/**`
(protected: owner approval).

Consequences: fewer runner units held for maintenance work. A re-run that arrives after the lease
is held starts a group of its own. Not verified against a live run.
