<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# 4200: requests for one release night

Task 4292. The rules are in [releases.md](../releases.md), "Asking for one night".

- A request names projects, not trains, and applies to every train of the project.
- It lives in the record of one night (the running one, else the next), so it expires by itself.
- The scheduler's tick keeps the stored requests when it saves its record: a request made while
  a tick is starting a build is not lost, and the next tick acts on it.
- `--skip` also holds `when_drained` and `after_run` starts of the project inside the window
  (`mode = "on"` only). Without this a skipped project could still build that night. In `watch`
  and `off` the schedules work as before. `mason release start` and release plans are the
  owner's own act and are not held.
- `--first` changes the order and passes the rules `mason_core::release_night` already has for
  it; it does not pass the CI or base gates.
