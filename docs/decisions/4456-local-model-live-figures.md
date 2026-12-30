<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# Local model accounts report live figures, not subscription windows

- A local or node model account lists no window that nobody reported.
- Its live figures are a call of their own, `GET /providers/live`, kept out of `UsageView` so
  that a figure changing every 5 s does not resend the usage view to every monitor.
- A figure nobody gave is absent (`has_*` false), never 0. A server's average speed of 0 means
  it has not measured one.
- The process's CPU and GPU are not split between accounts that share it; each gets the whole
  figure with `shared_with`.
- Only a loopback `endpoint` is measured. A `node` account is never measured from here, even when
  its address is loopback.
- The speed of the last stretch is tokens over wall time since the server was last seen idle.
  Deriving busy time from the server's averages was rejected: they are rounded, and the error
  grows with the totals until it exceeds a whole request.
- The sampler keeps nothing in the store.
