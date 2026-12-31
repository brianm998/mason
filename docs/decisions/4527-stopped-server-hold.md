<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 4527: a server the owner stopped is a hold of its own (task 4779)

- The account's hold has the kind `stopped`. It is not an outage: no alert, no attention item, no
  probe session and no backoff. No new table; the hold's kind and reason are what a restart reads.
- The reason says whether the server is still waiting for its sessions ("stopped by the owner, the
  server stops when its sessions end") or is stopped ("stopped by the owner").
- It ends when the server answers again for any reason (MASON's start, a login, by hand). For 30 s
  after a stop an answer is ignored unless the server was seen down in between.
- One hold per account: a pause in force at the stop, or made during it, is written into the stop's
  reason (its end in `backoff_ms`) and comes back as a pause when the stop ends. `resume` on a
  stopped account lifts only that pause; the server is started with `provider start`.
- `service` is a launchd label, never a command, so no caller can make the daemon run a program of
  its choice.
