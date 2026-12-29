# 4173: a post-land hold holds new work for 3 hours at most (#4344)

Status: proposed (amends 3716; waits for the owner's approval, as it changes when new work starts).

## Decision

- A post-land hold keeps when it began (`postland_holds.since`), so a restart does not start the
  clock again. A renewed hold keeps that time while any of its earlier red names is still red:
  red again in the new run, or not proved green on the new tip. A hold of only new names starts
  afresh. A hold that names nothing keeps its time.
- `post_land_hold_max_s` (project setting, default 10800, 0 = no limit) bounds how long the hold
  keeps new tasks from being admitted.
- Past the limit only admission opens. The hold stays with its names, goes on being retested,
  and still bars the same tasks from landing alone, so what they change is tested in a batch
  before it reaches the base. It ends only on proof or by the owner, as 3716 says.
- One alert per hold says, when the limit passes, what is red, the fix task and its state. A
  hold that a known red with a live fix already excuses (4123) raises none.
- A hold stored before this has no start time; it counts from the next daemon start.

## Why

The red pause ends by itself after 3 hours; the post-land hold had no limit. In the 70.6 hours
before 2026-12-27 a hold stood for 37.0 hours (two of them 22.7 h and 13.0 h) while the median
red fix took 1.9 h.

## Trade-off

New work starts on a base that may still be red, and can fail for a reason that is not its own.
No test verdict changes.
