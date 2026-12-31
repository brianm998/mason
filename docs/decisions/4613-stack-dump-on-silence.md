# 4613: dump stacks after 10 minutes without output

## Context
The stall rules (`cont_after_s`, `kill_after_s`) count CPU as progress, so a test that spins never
counts as silent, and nothing records where a hung run stands.

## Decision
- Silence for the dump is output only. CPU does not reset it.
- On by default (`dump_after_s = 600`), once per run: it only reads, so it changes no verdict and
  stops nothing. Held or waiting time is not silence.
- The dump is a file beside the log, not written into the log, which the step host owns and whose
  bytes are the watcher's own measure of output.
- Feedback gets at most 60 frame lines of one thread.

## Cost
Every watched run is read with `ps` each tick, and a quiet but healthy run over 10 minutes is
sampled once (`sample` suspends the process briefly while it reads).
