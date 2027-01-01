# 4755: a short landing build may run beside a whole-machine run

## Decision

- Landing work queued no later than a whole-machine request, or queued when the request could be
  granted, goes first.
- A whole-machine request that has waited `[order] exclusive_landing_wait_s` (300 s) no longer
  holds landing work back.
- A whole-machine run that has held the machine that long lets one short landing build run beside
  it. Short means it needs `compile` and no other slot of this machine.
- `--quiet` refuses the third rule. It is off by default.

## Why

One batch lands at a time, so a 3 min build that waits 50 min stalls every task behind it. A
whole-machine request does not have to be a measurement, so the default is shared and a
measurement says so (task #5011).

## Trade-off

A run that is timing something and does not say `--quiet` can have one compile job beside it. Its
own output says so when it ends. A stream of landing work can delay a request that has waited more
than 300 s; only one batch lands at a time, which bounds the stream.
