# 2674: scheduled checks lease and group-kill; grants judged by pid; claims guarded

## Decision

A scheduled check runs under a lowest-rank lease for the test step's units and kills its process group on timeout. An unlocked interactive grant whose client pid is known is judged by that pid, not a 5 s clock. A recurring job's claim is released by a drop guard.

## Why

Waiting is never failure: a stalled machine must not cost a healthy `mason run` its grant. A nightly must not compete with work the scheduler thinks has the machine, nor leave cargo processes under a deleted worktree. A panic must not silence a schedule until restart.

## Trust

`sched.rs` (leases) and `attention.rs` (alert list) are protected; the owner approves. The attention change only lists a new alert source.

## Not verified

See docs/stages/s2922.md.
