# 1715: held or waiting time is not silence

## Cause

`watch::tick` moved `last_progress` only on output or CPU change. A hold (heat shed, or a nested `mason run` waiting for a lease) spared the tree but left the clock running, so the first reading after the hold found the silence above `kill_after_s` and killed it.

## Decision

While any tree member is held or waiting, the clock restarts at every reading; `last_cont` is left alone. The cont rule therefore does not fire during a hold either (the shed's held processes were never continued anyway). `Action::Spared` still marks a hold that overlaps a silence of at least `kill_after`, so `stall_spared` keeps its meaning.

A process stopped by something other than the shed, in a tree that is otherwise held or waiting, is continued only after the hold ends and `cont_after` of silence follows.
